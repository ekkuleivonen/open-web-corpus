use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Cursor};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use async_trait::async_trait;
use datafusion::arrow::array::{RecordBatch, RecordBatchOptions, RecordBatchReader};
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::arrow::ipc::reader::StreamReader;
use datafusion::arrow::ipc::writer::StreamWriter;
use datafusion::catalog::empty::EmptyTable;
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::ScalarValue;
use datafusion::common::tree_node::TreeNodeRecursion;
use datafusion::error::{DataFusionError, Result as DFResult};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::logical_expr::{Expr, Operator, TableProviderFilterPushDown, TableType};
use datafusion::physical_expr::{EquivalenceProperties, PhysicalExpr};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, Partitioning, PlanProperties, execute_stream,
};
use datafusion::prelude::SessionContext;
use datafusion::sql::sqlparser::ast::{
    BinaryOperator, Expr as SqlExpr, JoinConstraint, JoinOperator, Select, SetExpr, Statement,
    TableFactor, Value as SqlValue, visit_expressions,
};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use datafusion::sql::sqlparser::tokenizer::Token;
use futures::{Stream, StreamExt, TryStreamExt};
use iroh_base::EndpointId;
use iroh_blobs::Hash;
use owc_pack::{Catalog, PackIndex, PackManifest, PackReadGuard, PackTable, PeerRecord, holders};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};

use crate::dom::DomTable;
use crate::{Answer, QueryLimits, context_over, only_questions, session};

const MAX_OPEN_FILES: usize = 4;
const BATCH_SIZE: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SiteScope {
    All,
    Sites(Vec<String>),
}

pub fn extract_sites(sql: &str) -> SiteScope {
    let Ok(stmts) = Parser::parse_sql(&GenericDialect {}, sql) else {
        return SiteScope::All;
    };
    let [Statement::Query(query)] = stmts.as_slice() else {
        return SiteScope::All;
    };
    let SetExpr::Select(select) = query.body.as_ref() else {
        return SiteScope::All;
    };
    if query.with.is_some() || !safe_sources(select) || has_subquery(query.as_ref()) {
        return SiteScope::All;
    }
    select
        .selection
        .as_ref()
        .map_or(SiteScope::All, sites_from_expr)
}

fn table_ref_name(factor: &TableFactor) -> Option<String> {
    let TableFactor::Table { name, alias, .. } = factor else {
        return None;
    };
    if let Some(a) = alias {
        return Some(a.name.value.to_ascii_lowercase());
    }
    name.0
        .last()
        .and_then(|p| p.as_ident())
        .map(|id| id.value.to_ascii_lowercase())
}

fn safe_sources(select: &Select) -> bool {
    let [from] = select.from.as_slice() else {
        return false;
    };
    let Some(base) = table_ref_name(&from.relation) else {
        return false;
    };
    let mut seen = HashSet::from([base]);
    for j in &from.joins {
        let Some(rhs) = table_ref_name(&j.relation) else {
            return false;
        };
        if seen.contains(&rhs) {
            return false;
        }
        let ok = match &j.join_operator {
            JoinOperator::Join(c)
            | JoinOperator::Inner(c)
            | JoinOperator::Left(c)
            | JoinOperator::LeftOuter(c) => capture_id_join(c, &seen, &rhs),
            _ => false,
        };
        if !ok {
            return false;
        }
        seen.insert(rhs);
    }
    true
}

fn capture_id_join(c: &JoinConstraint, seen: &HashSet<String>, rhs: &str) -> bool {
    match c {
        JoinConstraint::Using(cols) => cols.iter().any(|n| {
            n.0.last()
                .and_then(|p| p.as_ident())
                .is_some_and(|id| id.value.eq_ignore_ascii_case("capture_id"))
        }),
        JoinConstraint::On(e) => has_capture_id_eq(e, seen, rhs),
        _ => false,
    }
}

fn qualified_col(e: &SqlExpr, name: &str) -> Option<String> {
    let SqlExpr::CompoundIdentifier(parts) = e else {
        return None;
    };
    if parts.len() < 2
        || !parts
            .last()
            .is_some_and(|id| id.value.eq_ignore_ascii_case(name))
    {
        return None;
    }
    Some(parts[parts.len() - 2].value.to_ascii_lowercase())
}

fn has_capture_id_eq(e: &SqlExpr, seen: &HashSet<String>, rhs: &str) -> bool {
    match e {
        SqlExpr::Nested(x) => has_capture_id_eq(x, seen, rhs),
        SqlExpr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => has_capture_id_eq(left, seen, rhs) || has_capture_id_eq(right, seen, rhs),
        SqlExpr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } => match (
            qualified_col(left, "capture_id"),
            qualified_col(right, "capture_id"),
        ) {
            (Some(a), Some(b)) if a != b => {
                (seen.contains(&a) && b == rhs) || (seen.contains(&b) && a == rhs)
            }
            _ => false,
        },
        _ => false,
    }
}

fn has_subquery<T: datafusion::sql::sqlparser::ast::Visit>(node: &T) -> bool {
    visit_expressions(node, |e| {
        if matches!(
            e,
            SqlExpr::Subquery(_) | SqlExpr::InSubquery { .. } | SqlExpr::Exists { .. }
        ) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

fn is_col(e: &SqlExpr, name: &str) -> bool {
    match e {
        SqlExpr::Identifier(id) => id.value.eq_ignore_ascii_case(name),
        SqlExpr::CompoundIdentifier(parts) => parts
            .last()
            .is_some_and(|id| id.value.eq_ignore_ascii_case(name)),
        _ => false,
    }
}

fn sql_str(e: &SqlExpr) -> Option<String> {
    match e {
        SqlExpr::Value(v) => match &v.value {
            SqlValue::SingleQuotedString(s) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn sites_from_expr(e: &SqlExpr) -> SiteScope {
    match e {
        SqlExpr::Nested(x) => sites_from_expr(x),
        SqlExpr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => match (sites_from_expr(left), sites_from_expr(right)) {
            (SiteScope::All, x) | (x, SiteScope::All) => x,
            (SiteScope::Sites(a), SiteScope::Sites(b)) => {
                let keep: BTreeSet<String> = a.into_iter().collect();
                SiteScope::Sites(b.into_iter().filter(|s| keep.contains(s)).collect())
            }
        },
        SqlExpr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } => match (
            is_col(left, "site"),
            sql_str(right),
            is_col(right, "site"),
            sql_str(left),
        ) {
            (true, Some(s), _, _) | (_, _, true, Some(s)) => SiteScope::Sites(vec![s]),
            _ => SiteScope::All,
        },
        SqlExpr::InList {
            expr,
            list,
            negated: false,
        } if is_col(expr, "site") && !list.is_empty() => list
            .iter()
            .map(sql_str)
            .collect::<Option<BTreeSet<String>>>()
            .map_or(SiteScope::All, |s| {
                SiteScope::Sites(s.into_iter().collect())
            }),
        _ => SiteScope::All,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackAssignment {
    pub site: String,
    pub pack_ids: Vec<Hash>,
    pub capture_count: u64,
    pub candidates: Vec<EndpointId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackPlan {
    pub scope: SiteScope,
    pub local_packs: Vec<Hash>,
    pub local_captures: u64,
    pub remote_groups: Vec<PackAssignment>,
    pub missing_sites: BTreeMap<String, usize>,
    pub total_packs: usize,
    pub total_captures: u64,
}

impl PackPlan {
    fn coverage(
        &self,
        answered_packs: usize,
        answered_captures: u64,
        offline_sites: BTreeMap<String, usize>,
    ) -> PackCoverage {
        PackCoverage {
            answered_packs,
            total_packs: self.total_packs,
            answered_captures,
            total_captures: self.total_captures,
            offline_sites,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackCoverage {
    pub answered_packs: usize,
    pub total_packs: usize,
    pub answered_captures: u64,
    pub total_captures: u64,
    pub offline_sites: BTreeMap<String, usize>,
}

impl PackCoverage {
    pub fn format_footer(&self) -> String {
        let base = format!(
            "Answered from {} of {} packs ({} of {} captures",
            fmt_count(self.answered_packs as u64),
            fmt_count(self.total_packs as u64),
            fmt_count(self.answered_captures),
            fmt_count(self.total_captures),
        );
        if self.offline_sites.is_empty() {
            return format!("{base})");
        }
        let offline: usize = self.offline_sites.values().sum();
        let sites: Vec<&str> = self.offline_sites.keys().map(String::as_str).collect();
        format!(
            "{base}; {} packs offline: {})",
            fmt_count(offline as u64),
            sites.join(", ")
        )
    }
}

fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn plan_query(
    local_peer: EndpointId,
    catalog: &Catalog,
    peers: &[PeerRecord],
    local_packs: &HashSet<Hash>,
    sql: &str,
    k: usize,
) -> Result<PackPlan, String> {
    let scope = extract_sites(sql);
    let manifests = match &scope {
        SiteScope::All => catalog
            .packs_for(None, None, None)
            .map_err(|e| e.to_string())?,
        SiteScope::Sites(sites) => {
            let mut out = Vec::new();
            for site in sites {
                out.extend(
                    catalog
                        .packs_for(Some(site), None, None)
                        .map_err(|e| e.to_string())?,
                );
            }
            out
        }
    };
    let mut by_site: BTreeMap<String, Vec<PackManifest>> = BTreeMap::new();
    for m in manifests {
        by_site.entry(m.site.clone()).or_default().push(m);
    }
    let mut plan = PackPlan {
        scope,
        local_packs: Vec::new(),
        local_captures: 0,
        remote_groups: Vec::new(),
        missing_sites: BTreeMap::new(),
        total_packs: 0,
        total_captures: 0,
    };
    for (site, site_manifests) in by_site {
        let mut candidates = holders(peers, &site, k);
        candidates.retain(|&p| p != local_peer);
        let (mut remote_ids, mut remote_captures) = (Vec::new(), 0u64);
        for m in site_manifests {
            let captures = u64::from(m.capture_count);
            plan.total_packs += 1;
            plan.total_captures += captures;
            if local_packs.contains(&m.pack_id) {
                plan.local_packs.push(m.pack_id);
                plan.local_captures += captures;
            } else {
                remote_ids.push(m.pack_id);
                remote_captures += captures;
            }
        }
        if !remote_ids.is_empty() {
            if candidates.is_empty() {
                *plan.missing_sites.entry(site).or_default() += remote_ids.len();
            } else {
                plan.remote_groups.push(PackAssignment {
                    site,
                    pack_ids: remote_ids,
                    capture_count: remote_captures,
                    candidates,
                });
            }
        }
    }
    Ok(plan)
}

pub(crate) fn read_parquet_batches(
    path: &Path,
    expected: &SchemaRef,
    projection: Option<&[usize]>,
    batch_size: usize,
) -> io::Result<Box<dyn Iterator<Item = io::Result<RecordBatch>> + Send>> {
    let mut builder =
        ParquetRecordBatchReaderBuilder::try_new(File::open(path)?).map_err(io::Error::other)?;
    let mut order: Option<Vec<usize>> = None;
    if let Some(indices) = projection {
        let mut sorted = indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted != indices {
            order = Some(
                indices
                    .iter()
                    .map(|idx| sorted.binary_search(idx).unwrap())
                    .collect(),
            );
        }
        let mask = ProjectionMask::roots(builder.parquet_schema(), sorted);
        builder = builder.with_projection(mask);
    }
    let reader = builder
        .with_batch_size(batch_size.max(1))
        .build()
        .map_err(io::Error::other)?;
    let want = match projection {
        Some(indices) => Arc::new(expected.project(indices).map_err(io::Error::other)?),
        None => Arc::clone(expected),
    };
    let got = match &order {
        Some(ord) => Arc::new(reader.schema().project(ord).map_err(io::Error::other)?),
        None => reader.schema(),
    };
    if got.fields() != want.fields() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} schema mismatch", path.display()),
        ));
    }
    Ok(Box::new(reader.map(move |res| {
        let batch = res.map_err(io::Error::other)?;
        match &order {
            Some(ord) => batch.project(ord).map_err(io::Error::other),
            None => Ok(batch),
        }
    })))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteError {
    Sql(String),
    Unreachable(String),
}

#[async_trait]
pub trait PackRemote: Send + Sync {
    async fn run_sql(
        &self,
        peer: EndpointId,
        pack_ids: Vec<Hash>,
        sql: String,
    ) -> Result<Vec<u8>, RemoteError>;

    async fn scan_table(
        &self,
        peer: EndpointId,
        table: PackTable,
        pack_ids: Vec<Hash>,
        projection: Option<Vec<usize>>,
        filter_sql: Option<String>,
        limit: Option<usize>,
    ) -> Result<Vec<u8>, RemoteError>;
}

pub struct PackQueryAnswer {
    pub answer: Answer,
    pub coverage: PackCoverage,
}

#[derive(Default)]
struct GroupState {
    chosen: Option<EndpointId>,
    failed: HashSet<EndpointId>,
    reached: bool,
    offline: bool,
}

struct SharedGroup {
    assignment: PackAssignment,
    state: Mutex<GroupState>,
}

impl SharedGroup {
    fn new(assignment: PackAssignment) -> Self {
        Self {
            assignment,
            state: Mutex::new(GroupState::default()),
        }
    }

    fn candidate_order(&self) -> Option<Vec<EndpointId>> {
        let g = self.state.lock().unwrap();
        if g.offline {
            return None;
        }
        let mut out = Vec::with_capacity(self.assignment.candidates.len());
        if let Some(p) = g.chosen
            && !g.failed.contains(&p)
        {
            out.push(p);
        }
        for &p in &self.assignment.candidates {
            if !g.failed.contains(&p) && Some(p) != g.chosen {
                out.push(p);
            }
        }
        Some(out)
    }

    fn mark_offline(&self) -> bool {
        let mut g = self.state.lock().unwrap();
        let was_reached = g.reached;
        g.offline = true;
        was_reached
    }
}

#[derive(Clone)]
struct RemoteCtx {
    groups: Arc<Vec<SharedGroup>>,
    remote: Arc<dyn PackRemote>,
    output_limit: usize,
}

enum LocalSource {
    None,
    Parquet(Vec<PathBuf>),
    Provider(Arc<dyn TableProvider>),
}

struct PackTableProvider {
    table: PackTable,
    schema: SchemaRef,
    local: LocalSource,
    remote: Option<RemoteCtx>,
}

impl fmt::Debug for PackTableProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PackTableProvider({})", self.table.name())
    }
}

enum ExecPartition {
    Parquet(Vec<PathBuf>),
    Delegated(Arc<dyn ExecutionPlan>, usize),
    Remote(usize),
}

struct PackScanExec {
    table: PackTable,
    full_schema: SchemaRef,
    schema: SchemaRef,
    projection: Option<Vec<usize>>,
    filter_sql: Option<String>,
    limit: Option<usize>,
    partitions: Vec<ExecPartition>,
    remote: Option<RemoteCtx>,
    properties: Arc<PlanProperties>,
}

impl fmt::Debug for PackScanExec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PackScanExec({})", self.table.name())
    }
}

impl DisplayAs for PackScanExec {
    fn fmt_as(&self, _t: DisplayFormatType, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PackScanExec: table={}", self.table.name())
    }
}

#[async_trait]
impl TableProvider for PackTableProvider {
    fn schema(&self) -> SchemaRef {
        Arc::clone(&self.schema)
    }

    fn table_type(&self) -> TableType {
        TableType::Base
    }

    fn supports_filters_pushdown(
        &self,
        filters: &[&Expr],
    ) -> DFResult<Vec<TableProviderFilterPushDown>> {
        let push = self.remote.is_some();
        Ok(filters
            .iter()
            .map(|f| {
                if push && expr_to_sql(f).is_some() {
                    TableProviderFilterPushDown::Inexact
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
    ) -> DFResult<Arc<dyn ExecutionPlan>> {
        let schema = match projection {
            Some(i) => Arc::new(self.schema.project(i)?),
            None => Arc::clone(&self.schema),
        };
        let mut partitions = Vec::new();
        match &self.local {
            LocalSource::None => {}
            LocalSource::Parquet(paths) if !paths.is_empty() => {
                let n = paths.len().min(MAX_OPEN_FILES);
                let mut chunks = vec![Vec::new(); n];
                for (i, p) in paths.iter().enumerate() {
                    chunks[i % n].push(p.clone());
                }
                partitions.extend(chunks.into_iter().map(ExecPartition::Parquet));
            }
            LocalSource::Parquet(_) => {}
            LocalSource::Provider(p) => {
                let plan = p.scan(state, projection, filters, limit).await?;
                for idx in 0..plan.properties().output_partitioning().partition_count() {
                    partitions.push(ExecPartition::Delegated(Arc::clone(&plan), idx));
                }
            }
        }
        let filter_sql = self.remote.as_ref().and_then(|r| {
            partitions.extend((0..r.groups.len()).map(ExecPartition::Remote));
            let pushed: Vec<String> = filters.iter().filter_map(expr_to_sql).collect();
            (!pushed.is_empty()).then(|| pushed.join(" AND "))
        });
        let properties = Arc::new(PlanProperties::new(
            EquivalenceProperties::new(Arc::clone(&schema)),
            Partitioning::UnknownPartitioning(partitions.len().max(1)),
            EmissionType::Incremental,
            Boundedness::Bounded,
        ));
        Ok(Arc::new(PackScanExec {
            table: self.table,
            full_schema: Arc::clone(&self.schema),
            schema,
            projection: projection.map(<[usize]>::to_vec),
            filter_sql,
            limit,
            partitions,
            remote: self.remote.clone(),
            properties,
        }))
    }
}

impl ExecutionPlan for PackScanExec {
    fn name(&self) -> &str {
        "PackScanExec"
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        Vec::new()
    }

    fn apply_expressions(
        &self,
        _f: &mut dyn FnMut(&Arc<dyn PhysicalExpr>) -> DFResult<TreeNodeRecursion>,
    ) -> DFResult<TreeNodeRecursion> {
        Ok(TreeNodeRecursion::Continue)
    }

    fn with_new_children(
        self: Arc<Self>,
        children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> DFResult<Arc<dyn ExecutionPlan>> {
        if !children.is_empty() {
            return Err(DataFusionError::Internal(
                "PackScanExec takes no children".to_owned(),
            ));
        }
        Ok(self)
    }

    fn execute(
        &self,
        partition: usize,
        context: Arc<TaskContext>,
    ) -> DFResult<SendableRecordBatchStream> {
        match self.partitions.get(partition) {
            None => Ok(Box::pin(RecordBatchStreamAdapter::new(
                Arc::clone(&self.schema),
                futures::stream::empty(),
            ))),
            Some(ExecPartition::Delegated(plan, idx)) => plan.execute(*idx, context),
            Some(ExecPartition::Parquet(paths)) => Ok(stream_parquet_paths(
                paths.clone(),
                Arc::clone(&self.full_schema),
                Arc::clone(&self.schema),
                self.projection.clone(),
                self.limit,
            )),
            Some(ExecPartition::Remote(idx)) => Ok(stream_remote_group(
                self.remote.clone().expect("remote partition has context"),
                *idx,
                self.table,
                Arc::clone(&self.schema),
                self.projection.clone(),
                self.filter_sql.clone(),
                self.limit,
            )),
        }
    }
}

fn stream_parquet_paths(
    paths: Vec<PathBuf>,
    full_schema: SchemaRef,
    schema: SchemaRef,
    projection: Option<Vec<usize>>,
    limit: Option<usize>,
) -> SendableRecordBatchStream {
    let (tx, rx) = mpsc::channel(2);
    tokio::task::spawn_blocking(move || {
        let res = (|| -> DFResult<()> {
            let mut left = limit;
            for path in paths {
                if left == Some(0) || tx.is_closed() {
                    return Ok(());
                }
                let bs = left.map_or(BATCH_SIZE, |n| n.min(BATCH_SIZE));
                let iter = read_parquet_batches(&path, &full_schema, projection.as_deref(), bs)
                    .map_err(|e| DataFusionError::External(Box::new(e)))?;
                for batch in iter {
                    let mut batch = batch.map_err(|e| DataFusionError::External(Box::new(e)))?;
                    if batch.num_rows() == 0 {
                        continue;
                    }
                    if let Some(n) = left.as_mut() {
                        if batch.num_rows() > *n {
                            batch = batch.slice(0, *n);
                        }
                        *n -= batch.num_rows();
                    }
                    if tx.blocking_send(Ok(batch)).is_err() || left == Some(0) {
                        return Ok(());
                    }
                }
            }
            Ok(())
        })();
        if let Err(err) = res {
            let _ = tx.blocking_send(Err(err));
        }
    });
    let stream = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Box::pin(RecordBatchStreamAdapter::new(schema, stream))
}

fn stream_remote_group(
    ctx: RemoteCtx,
    remote_idx: usize,
    table: PackTable,
    expected_schema: SchemaRef,
    projection: Option<Vec<usize>>,
    filter_sql: Option<String>,
    limit: Option<usize>,
) -> SendableRecordBatchStream {
    let schema = Arc::clone(&expected_schema);
    let stream = futures::stream::once(async move {
        let group = &ctx.groups[remote_idx];
        let Some(candidates) = group.candidate_order() else {
            return Ok(Vec::new());
        };
        for peer in candidates {
            let bytes = match ctx
                .remote
                .scan_table(
                    peer,
                    table,
                    group.assignment.pack_ids.clone(),
                    projection.clone(),
                    filter_sql.clone(),
                    limit,
                )
                .await
            {
                Ok(bytes) => bytes,
                Err(RemoteError::Sql(err)) => return Err(DataFusionError::Execution(err)),
                Err(RemoteError::Unreachable(_)) => {
                    group.state.lock().unwrap().failed.insert(peer);
                    continue;
                }
            };
            if bytes.len() > ctx.output_limit {
                return Err(DataFusionError::Execution(
                    "remote scan exceeded output byte limit".to_owned(),
                ));
            }
            match decode_ipc_batches(&bytes) {
                Ok((decoded, batches)) if decoded.fields() == expected_schema.fields() => {
                    let mut g = group.state.lock().unwrap();
                    if g.offline {
                        return Ok(Vec::new());
                    }
                    g.chosen = Some(peer);
                    g.reached = true;
                    return Ok(batches);
                }
                _ => {
                    group.state.lock().unwrap().failed.insert(peer);
                }
            }
        }
        if group.mark_offline() {
            return Err(DataFusionError::Execution(format!(
                "site {} became unreachable mid-query",
                group.assignment.site
            )));
        }
        Ok(Vec::new())
    })
    .map_ok(|batches| futures::stream::iter(batches.into_iter().map(Ok)))
    .try_flatten();
    Box::pin(RecordBatchStreamAdapter::new(schema, stream))
}

fn expr_to_sql(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Column(c) => Some(format!("\"{}\"", c.name.replace('"', "\"\""))),
        Expr::Alias(a) => expr_to_sql(&a.expr),
        Expr::Literal(v, _) => scalar_to_sql(v),
        Expr::BinaryExpr(b) => {
            let op = match b.op {
                Operator::Eq => "=",
                Operator::NotEq => "<>",
                Operator::Lt => "<",
                Operator::LtEq => "<=",
                Operator::Gt => ">",
                Operator::GtEq => ">=",
                Operator::And => "AND",
                Operator::Or => "OR",
                _ => return None,
            };
            Some(format!(
                "({} {op} {})",
                expr_to_sql(&b.left)?,
                expr_to_sql(&b.right)?
            ))
        }
        Expr::Not(e) => Some(format!("(NOT {})", expr_to_sql(e)?)),
        Expr::IsNull(e) => Some(format!("({} IS NULL)", expr_to_sql(e)?)),
        Expr::IsNotNull(e) => Some(format!("({} IS NOT NULL)", expr_to_sql(e)?)),
        Expr::InList(l) if !l.list.is_empty() => {
            let items: Vec<String> = l.list.iter().map(expr_to_sql).collect::<Option<_>>()?;
            let op = if l.negated { "NOT IN" } else { "IN" };
            Some(format!(
                "({} {op} ({}))",
                expr_to_sql(&l.expr)?,
                items.join(", ")
            ))
        }
        Expr::Between(b) => {
            let op = if b.negated { "NOT BETWEEN" } else { "BETWEEN" };
            Some(format!(
                "({} {op} {} AND {})",
                expr_to_sql(&b.expr)?,
                expr_to_sql(&b.low)?,
                expr_to_sql(&b.high)?
            ))
        }
        Expr::Like(l) if l.escape_char.is_none() => {
            let op = match (l.negated, l.case_insensitive) {
                (false, false) => "LIKE",
                (true, false) => "NOT LIKE",
                (false, true) => "ILIKE",
                (true, true) => "NOT ILIKE",
            };
            Some(format!(
                "({} {op} {})",
                expr_to_sql(&l.expr)?,
                expr_to_sql(&l.pattern)?
            ))
        }
        _ => None,
    }
}

fn scalar_to_sql(val: &ScalarValue) -> Option<String> {
    if val.is_null() {
        return Some("NULL".to_owned());
    }
    match val {
        ScalarValue::Boolean(Some(b)) => Some(if *b { "TRUE" } else { "FALSE" }.to_owned()),
        ScalarValue::Int8(Some(n)) => Some(n.to_string()),
        ScalarValue::Int16(Some(n)) => Some(n.to_string()),
        ScalarValue::Int32(Some(n)) => Some(n.to_string()),
        ScalarValue::Int64(Some(n)) => Some(n.to_string()),
        ScalarValue::UInt8(Some(n)) => Some(n.to_string()),
        ScalarValue::UInt16(Some(n)) => Some(n.to_string()),
        ScalarValue::UInt32(Some(n)) => Some(n.to_string()),
        ScalarValue::UInt64(Some(n)) => Some(n.to_string()),
        ScalarValue::Float32(Some(n)) if n.is_finite() => Some(n.to_string()),
        ScalarValue::Float64(Some(n)) if n.is_finite() => Some(n.to_string()),
        ScalarValue::Utf8(Some(s))
        | ScalarValue::Utf8View(Some(s))
        | ScalarValue::LargeUtf8(Some(s)) => Some(format!("'{}'", s.replace('\'', "''"))),
        _ => None,
    }
}

fn pack_table_provider(
    pack_index: &PackIndex,
    table: PackTable,
    pack_ids: &[Hash],
) -> Result<(Arc<dyn TableProvider>, u64), String> {
    if pack_ids.is_empty() {
        return Ok((Arc::new(EmptyTable::new(table.schema())), 0));
    }
    let mut paths = Vec::with_capacity(pack_ids.len());
    let mut bytes = 0u64;
    for &pack_id in pack_ids {
        let path = pack_index.table_path(pack_id, table);
        let meta = fs::metadata(&path)
            .map_err(|e| format!("missing pack table {}: {e}", path.display()))?;
        bytes = bytes.saturating_add(meta.len());
        paths.push(path);
    }
    let provider: Arc<dyn TableProvider> = if table == PackTable::Dom {
        Arc::new(DomTable::from_parquet_paths(paths))
    } else {
        Arc::new(PackTableProvider {
            table,
            schema: table.schema(),
            local: LocalSource::Parquet(paths),
            remote: None,
        })
    };
    Ok((provider, bytes))
}

async fn pack_context(
    pack_index: &PackIndex,
    pack_ids: &[Hash],
    limits: QueryLimits,
) -> Result<SessionContext, String> {
    let mut base = Vec::with_capacity(PackTable::ALL.len());
    let mut bytes = 0u64;
    for table in PackTable::ALL {
        let (provider, b) = pack_table_provider(pack_index, table, pack_ids)?;
        bytes = bytes.saturating_add(b);
        base.push((table.name(), provider));
    }
    context_over(session(limits, bytes)?, base).await
}

async fn execute_sql_stream(
    ctx: &SessionContext,
    sql: &str,
    limits: QueryLimits,
) -> Result<(SchemaRef, SendableRecordBatchStream), String> {
    let frame = ctx
        .sql_with_options(sql, only_questions())
        .await
        .map_err(|e| limits.said(&e))?;
    let schema = Arc::new(frame.schema().as_arrow().clone());
    let task = Arc::new(frame.task_ctx());
    let plan = frame
        .create_physical_plan()
        .await
        .map_err(|e| limits.said(&e))?;
    Ok((
        schema,
        execute_stream(plan, task).map_err(|e| limits.said(&e))?,
    ))
}

async fn empty_pack_schema(
    pack_index: &PackIndex,
    sql: &str,
    limits: QueryLimits,
) -> Result<SchemaRef, String> {
    let ctx = pack_context(pack_index, &[], limits).await?;
    let frame = ctx
        .sql_with_options(sql, only_questions())
        .await
        .map_err(|e| limits.said(&e))?;
    Ok(Arc::new(frame.schema().as_arrow().clone()))
}

struct GuardedStream {
    inner: SendableRecordBatchStream,
    _guard: PackReadGuard,
}

impl Stream for GuardedStream {
    type Item = DFResult<RecordBatch>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

pub async fn query_local_packs(
    pack_index: &PackIndex,
    pack_ids: &[Hash],
    sql: &str,
    limits: QueryLimits,
) -> Result<Answer, String> {
    let guard = pack_index.read_guard().await;
    query_local_packs_with_guard(pack_index, pack_ids, sql, limits, guard).await
}

pub async fn query_local_packs_with_guard(
    pack_index: &PackIndex,
    pack_ids: &[Hash],
    sql: &str,
    limits: QueryLimits,
    guard: PackReadGuard,
) -> Result<Answer, String> {
    let deadline = Instant::now() + limits.time;
    timeout_at(deadline, async {
        let ctx = pack_context(pack_index, pack_ids, limits).await?;
        let (schema, stream) = execute_sql_stream(&ctx, sql, limits).await?;
        let cols = schema.fields().iter().map(|f| f.name().clone()).collect();
        let guarded = Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&schema),
            GuardedStream {
                inner: stream,
                _guard: guard,
            },
        ));
        Ok(Answer::from_stream(cols, guarded, limits, deadline))
    })
    .await
    .unwrap_or_else(|_| Err(limits.time_exceeded()))
}

pub fn decode_ipc_batches(bytes: &[u8]) -> Result<(SchemaRef, Vec<RecordBatch>), String> {
    let reader = StreamReader::try_new(Cursor::new(bytes), None).map_err(|e| e.to_string())?;
    let schema = reader.schema();
    let batches = reader
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok((schema, batches))
}

async fn collect_stream_ipc(
    mut stream: SendableRecordBatchStream,
    schema: &SchemaRef,
    limits: QueryLimits,
    deadline: Instant,
    retag: Option<&SchemaRef>,
) -> Result<Vec<u8>, String> {
    let out_schema = retag.unwrap_or(schema);
    let mut writer = StreamWriter::try_new(Vec::new(), out_schema).map_err(|e| e.to_string())?;
    loop {
        let next = match timeout_at(deadline, stream.next()).await {
            Ok(Some(res)) => res,
            Ok(None) => break,
            Err(_) => return Err(limits.time_exceeded()),
        };
        let batch = next.map_err(|e| limits.said(&e))?;
        if batch.num_rows() == 0 {
            continue;
        }
        let batch = match retag {
            Some(target) if target.fields().is_empty() => RecordBatch::try_new_with_options(
                Arc::clone(target),
                Vec::new(),
                &RecordBatchOptions::new().with_row_count(Some(batch.num_rows())),
            )
            .map_err(|e| e.to_string())?,
            Some(target) => RecordBatch::try_new(Arc::clone(target), batch.columns().to_vec())
                .map_err(|e| e.to_string())?,
            None => batch,
        };
        writer.write(&batch).map_err(|e| e.to_string())?;
        if writer.get_ref().len() > limits.output {
            return Err(limits.output_exceeded());
        }
    }
    writer.finish().map_err(|e| e.to_string())?;
    let bytes = writer.into_inner().map_err(|e| e.to_string())?;
    if bytes.len() > limits.output {
        return Err(limits.output_exceeded());
    }
    Ok(bytes)
}

pub async fn query_local_packs_ipc(
    pack_index: &PackIndex,
    pack_ids: &[Hash],
    sql: &str,
    limits: QueryLimits,
) -> Result<Vec<u8>, String> {
    let guard = pack_index.read_guard().await;
    query_local_packs_ipc_with_guard(pack_index, pack_ids, sql, limits, &guard).await
}

pub async fn query_local_packs_ipc_with_guard(
    pack_index: &PackIndex,
    pack_ids: &[Hash],
    sql: &str,
    limits: QueryLimits,
    _guard: &PackReadGuard,
) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + limits.time;
    timeout_at(deadline, async {
        let ctx = pack_context(pack_index, pack_ids, limits).await?;
        let (schema, stream) = execute_sql_stream(&ctx, sql, limits).await?;
        collect_stream_ipc(stream, &schema, limits, deadline, None).await
    })
    .await
    .unwrap_or_else(|_| Err(limits.time_exceeded()))
}

pub async fn scan_local_packs_ipc(
    pack_index: &PackIndex,
    table: PackTable,
    pack_ids: &[Hash],
    projection: Option<Vec<usize>>,
    filter_sql: Option<&str>,
    limit: Option<usize>,
    limits: QueryLimits,
) -> Result<Vec<u8>, String> {
    let guard = pack_index.read_guard().await;
    scan_local_packs_ipc_with_guard(
        pack_index, table, pack_ids, projection, filter_sql, limit, limits, &guard,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn scan_local_packs_ipc_with_guard(
    pack_index: &PackIndex,
    table: PackTable,
    pack_ids: &[Hash],
    projection: Option<Vec<usize>>,
    filter_sql: Option<&str>,
    limit: Option<usize>,
    limits: QueryLimits,
    _guard: &PackReadGuard,
) -> Result<Vec<u8>, String> {
    if let Some(filter) = filter_sql {
        let mut parser = Parser::new(&GenericDialect {})
            .try_with_sql(filter)
            .map_err(|e| e.to_string())?;
        let expr = parser.parse_expr().map_err(|e| e.to_string())?;
        if parser.peek_token().token != Token::EOF || has_subquery(&expr) {
            return Err("invalid scan filter expression".to_owned());
        }
    }
    let full_schema = table.schema();
    let indices: Vec<usize> = match &projection {
        Some(cols) => {
            if let Some(&bad) = cols.iter().find(|&&c| c >= full_schema.fields().len()) {
                return Err(format!(
                    "column index {bad} out of range for {}",
                    table.name()
                ));
            }
            cols.clone()
        }
        None => (0..full_schema.fields().len()).collect(),
    };
    let projected = Arc::new(full_schema.project(&indices).map_err(|e| e.to_string())?);
    let (provider, bytes) = pack_table_provider(pack_index, table, pack_ids)?;
    let deadline = Instant::now() + limits.time;
    if pack_ids.is_empty() {
        let empty = Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&projected),
            futures::stream::empty(),
        ));
        return collect_stream_ipc(empty, &projected, limits, deadline, None).await;
    }
    timeout_at(deadline, async {
        let ctx = session(limits, bytes)?;
        ctx.register_table(table.name(), provider)
            .map_err(|e| e.to_string())?;
        let select_list = if indices.is_empty() {
            "1".to_owned()
        } else {
            indices
                .iter()
                .enumerate()
                .map(|(pos, &idx)| {
                    format!(
                        "\"{}\" AS \"__c{pos}\"",
                        full_schema.field(idx).name().replace('"', "\"\"")
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut sql = format!("SELECT {select_list} FROM \"{}\"", table.name());
        if let Some(filter) = filter_sql {
            sql.push_str(&format!(" WHERE ({filter})"));
        }
        if let Some(n) = limit {
            sql.push_str(&format!(" LIMIT {n}"));
        }
        let (raw_schema, stream) = execute_sql_stream(&ctx, &sql, limits).await?;
        collect_stream_ipc(stream, &raw_schema, limits, deadline, Some(&projected)).await
    })
    .await
    .unwrap_or_else(|_| Err(limits.time_exceeded()))
}

pub async fn execute_pack_query(
    pack_index: &PackIndex,
    plan: PackPlan,
    sql: &str,
    remote: Arc<dyn PackRemote>,
    limits: QueryLimits,
) -> Result<PackQueryAnswer, String> {
    let guard = pack_index.read_guard().await;
    execute_pack_query_with_guard(pack_index, plan, sql, remote, limits, guard).await
}

pub async fn execute_pack_query_with_guard(
    pack_index: &PackIndex,
    plan: PackPlan,
    sql: &str,
    remote: Arc<dyn PackRemote>,
    limits: QueryLimits,
    guard: PackReadGuard,
) -> Result<PackQueryAnswer, String> {
    let deadline = Instant::now() + limits.time;
    if plan.total_packs == 0 {
        return Ok(PackQueryAnswer {
            answer: query_local_packs_with_guard(pack_index, &[], sql, limits, guard).await?,
            coverage: plan.coverage(0, 0, BTreeMap::new()),
        });
    }
    if plan.remote_groups.is_empty() {
        let answer = if plan.local_packs.is_empty() {
            let schema = empty_pack_schema(pack_index, sql, limits).await?;
            Answer::empty(schema, limits, deadline)
        } else {
            query_local_packs_with_guard(pack_index, &plan.local_packs, sql, limits, guard).await?
        };
        let coverage = plan.coverage(
            plan.local_packs.len(),
            plan.local_captures,
            plan.missing_sites.clone(),
        );
        return Ok(PackQueryAnswer { answer, coverage });
    }
    if plan.local_packs.is_empty() && plan.remote_groups.len() == 1 && plan.missing_sites.is_empty()
    {
        drop(guard);
        let empty_schema = empty_pack_schema(pack_index, sql, limits).await?;
        let group = &plan.remote_groups[0];
        for &peer in &group.candidates {
            let reply = timeout_at(
                deadline,
                remote.run_sql(peer, group.pack_ids.clone(), sql.to_owned()),
            )
            .await
            .map_err(|_| limits.time_exceeded())?;
            let bytes = match reply {
                Ok(bytes) => bytes,
                Err(RemoteError::Sql(err)) => return Err(err),
                Err(RemoteError::Unreachable(_)) => continue,
            };
            if bytes.len() > limits.output {
                return Err(limits.output_exceeded());
            }
            if let Ok((schema, batches)) = decode_ipc_batches(&bytes)
                && schema.fields() == empty_schema.fields()
            {
                return Ok(PackQueryAnswer {
                    answer: Answer::from_batches(schema, batches, limits, deadline),
                    coverage: plan.coverage(
                        group.pack_ids.len(),
                        group.capture_count,
                        BTreeMap::new(),
                    ),
                });
            }
        }
        return Ok(PackQueryAnswer {
            answer: Answer::empty(empty_schema, limits, deadline),
            coverage: plan.coverage(
                0,
                0,
                BTreeMap::from([(group.site.clone(), group.pack_ids.len())]),
            ),
        });
    }

    let groups: Arc<Vec<SharedGroup>> = Arc::new(
        plan.remote_groups
            .iter()
            .cloned()
            .map(SharedGroup::new)
            .collect(),
    );
    let rctx = RemoteCtx {
        groups: Arc::clone(&groups),
        remote,
        output_limit: limits.output,
    };
    let mut base: Vec<(&str, Arc<dyn TableProvider>)> = Vec::with_capacity(PackTable::ALL.len());
    let mut local_bytes = 0u64;
    for table in PackTable::ALL {
        let local = if plan.local_packs.is_empty() {
            LocalSource::None
        } else {
            let (provider, bytes) = pack_table_provider(pack_index, table, &plan.local_packs)?;
            local_bytes = local_bytes.saturating_add(bytes);
            LocalSource::Provider(provider)
        };
        base.push((
            table.name(),
            Arc::new(PackTableProvider {
                table,
                schema: table.schema(),
                local,
                remote: Some(rctx.clone()),
            }),
        ));
    }
    let (schema, batches) = timeout_at(deadline, async {
        let ctx = context_over(session(limits, local_bytes)?, base).await?;
        let (schema, mut stream) = execute_sql_stream(&ctx, sql, limits).await?;
        let (mut collected, mut total_bytes) = (Vec::new(), 0usize);
        while let Some(next) = stream.next().await {
            let batch = next.map_err(|e| limits.said(&e))?;
            if batch.num_rows() == 0 {
                continue;
            }
            total_bytes = total_bytes.saturating_add(batch.get_array_memory_size());
            if total_bytes > limits.output {
                return Err(limits.output_exceeded());
            }
            collected.push(batch);
        }
        Ok((schema, collected))
    })
    .await
    .unwrap_or_else(|_| Err(limits.time_exceeded()))?;
    drop(guard);

    let mut offline_sites = plan.missing_sites.clone();
    let mut answered_packs = plan.local_packs.len();
    let mut answered_captures = plan.local_captures;
    for group in groups.iter() {
        let g = group.state.lock().unwrap();
        if g.offline {
            *offline_sites
                .entry(group.assignment.site.clone())
                .or_default() += group.assignment.pack_ids.len();
        } else if g.reached {
            answered_packs += group.assignment.pack_ids.len();
            answered_captures += group.assignment.capture_count;
        }
    }
    let coverage = plan.coverage(answered_packs, answered_captures, offline_sites);
    let answer = if coverage.answered_packs == 0 && !coverage.offline_sites.is_empty() {
        Answer::empty(schema, limits, deadline)
    } else {
        Answer::from_batches(schema, batches, limits, deadline)
    };
    Ok(PackQueryAnswer { answer, coverage })
}
