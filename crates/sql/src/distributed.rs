mod fragment;
mod sites;
mod task;

use std::sync::Arc;

use datafusion::arrow::datatypes::DataType;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{Column, Result, ScalarValue, plan_err};
use datafusion::datasource::provider_as_source;
use datafusion::functions::core::expr_fn::coalesce;
use datafusion::functions_aggregate::expr_fn::{count, max, min, sum};
use datafusion::logical_expr::{
    Aggregate, Distinct, Expr, ExprSchemable, LogicalPlan, LogicalPlanBuilder, Operator, TableScan,
    cast, when,
};
use datafusion::physical_plan::{ExecutionPlan, execute_stream};
use datafusion::physical_planner::{DefaultPhysicalPlanner, PhysicalPlanner};
use datafusion::prelude::{SessionContext, col, lit};
use datafusion_distributed::{DistributedConfig, DistributedExt};
use owc_store::{ReaderGuard, SegmentFiles, WordCounts};
use tokio::time::Instant;
use url::Url;

use super::{
    Answer, QueryLimits, context_over, empty_tables, only_questions, over_segments, search, session,
};
pub use datafusion_distributed::{Worker, grpc::BoxCloneSyncChannel};
pub use fragment::Fragment;
use fragment::{Kind, aligned, can_ship_rows};
pub use sites::{SiteScope, SiteTargets};
use task::{Bound, Channels, Codec, Holders, SnapshotExec};
pub use task::{COULD_NOT_READ, Cost, MAX_MESSAGE, Unreadable, task_bytes, unreadable};

pub const MAX_INPUTS: usize = 32;

pub struct Question {
    pub reads_collection: bool,
    strays: bool,
    original: LogicalPlan,
    plan: LogicalPlan,
    context: SessionContext,
}

pub async fn question(sql: &str, limits: QueryLimits) -> Result<Question, String> {
    question_with_views(sql, limits, &[]).await
}

pub async fn question_with_views(
    sql: &str,
    limits: QueryLimits,
    views: &[crate::views::FleetView],
) -> Result<Question, String> {
    let (context, resolved_views) =
        context_over(session(limits)?, empty_tables(), views, Some(sql)).await?;
    let frame = context
        .sql_with_options(sql, only_questions())
        .await
        .map_err(|e| crate::views::broken_view_error(sql, &resolved_views, limits.said(&e)))?;
    let strays = crate::css::strays(frame.logical_plan()).map_err(|e| limits.said(&e))?;
    let reads_collection = strays || scans_collection(frame.logical_plan(), true);
    let plan = context
        .state()
        .optimize(frame.logical_plan())
        .map_err(|e| limits.said(&e))?;
    Ok(Question {
        reads_collection,
        strays,
        original: frame.into_unoptimized_plan(),
        plan,
        context,
    })
}

fn restriction(plan: &LogicalPlan) -> Option<String> {
    if let LogicalPlan::Filter(filter) = plan
        && fragment::same_site(&filter.input)
    {
        for term in datafusion::logical_expr::utils::split_conjunction(&filter.predicate) {
            if let Expr::BinaryExpr(b) = term
                && b.op == Operator::Eq
                && let (
                    Expr::Column(c),
                    Expr::Literal(ScalarValue::Utf8(Some(s)) | ScalarValue::Utf8View(Some(s)), _),
                ) = (&*b.left, &*b.right)
                && c.name == "site"
            {
                return Some(s.clone());
            }
        }
    }
    match plan {
        LogicalPlan::Join(_) if !fragment::same_site(plan) => None,
        LogicalPlan::Projection(_)
        | LogicalPlan::Filter(_)
        | LogicalPlan::Join(_)
        | LogicalPlan::Window(_)
        | LogicalPlan::Explain(_)
        | LogicalPlan::Analyze(_)
        | LogicalPlan::SubqueryAlias(_)
        | LogicalPlan::Sort(_)
        | LogicalPlan::Limit(_)
        | LogicalPlan::Aggregate(_)
        | LogicalPlan::Distinct(_) => plan.inputs().into_iter().find_map(restriction),
        _ => None,
    }
}

enum PartialKind {
    Count,
    Sum,
    Min,
    Max,
    Avg,
}

type PartialSplit = (LogicalPlan, Vec<(usize, PartialKind)>);

fn split_aggregate(agg: &Aggregate) -> Result<Option<PartialSplit>> {
    if !aligned(&agg.input)
        || agg
            .group_expr
            .iter()
            .any(|e| matches!(e, Expr::GroupingSet(_)))
    {
        return Ok(None);
    }
    let mut partial_aggs = Vec::new();
    let mut mapping = Vec::new();
    for (idx, expr) in agg.aggr_expr.iter().enumerate() {
        let Expr::AggregateFunction(f) = expr.clone().unalias() else {
            return Ok(None);
        };
        if f.params.distinct || !f.params.order_by.is_empty() || f.params.null_treatment.is_some() {
            return Ok(None);
        }
        let pos = partial_aggs.len();
        match f.func.name() {
            "count" => {
                partial_aggs.push(expr.clone().unalias().alias(format!("__owc_p_{idx}")));
                mapping.push((pos, PartialKind::Count));
            }
            "sum" => {
                partial_aggs.push(expr.clone().unalias().alias(format!("__owc_p_{idx}")));
                mapping.push((pos, PartialKind::Sum));
            }
            "min" => {
                partial_aggs.push(expr.clone().unalias().alias(format!("__owc_p_{idx}")));
                mapping.push((pos, PartialKind::Min));
            }
            "max" => {
                partial_aggs.push(expr.clone().unalias().alias(format!("__owc_p_{idx}")));
                mapping.push((pos, PartialKind::Max));
            }
            "avg" => {
                let [arg] = f.params.args.as_slice() else {
                    return Ok(None);
                };
                let arg_type = arg.get_type(agg.input.schema())?;
                if !arg_type.is_integer() && !arg_type.is_floating() {
                    return Ok(None);
                }
                let mut sum_expr = sum(cast(arg.clone(), DataType::Float64));
                let mut cnt_expr = count(arg.clone());
                if let Some(filter) = &f.params.filter {
                    if let Expr::AggregateFunction(ref mut sf) = sum_expr {
                        sf.params.filter = Some(filter.clone());
                    }
                    if let Expr::AggregateFunction(ref mut cf) = cnt_expr {
                        cf.params.filter = Some(filter.clone());
                    }
                }
                partial_aggs.push(sum_expr.alias(format!("__owc_s_{idx}")));
                partial_aggs.push(cnt_expr.alias(format!("__owc_c_{idx}")));
                mapping.push((pos, PartialKind::Avg));
            }
            _ => return Ok(None),
        }
    }
    let group_expr: Vec<Expr> = agg
        .group_expr
        .iter()
        .enumerate()
        .map(|(i, e)| e.clone().unalias().alias(format!("__owc_g_{i}")))
        .collect();
    let partial = LogicalPlanBuilder::from((*agg.input).clone())
        .aggregate(group_expr, partial_aggs)?
        .build()?;
    Ok(Some((partial, mapping)))
}

fn combine_aggregate(
    agg: &Aggregate,
    scan: LogicalPlan,
    mapping: &[(usize, PartialKind)],
) -> Result<LogicalPlan> {
    let scan_schema = scan.schema();
    let group_len = agg.group_expr.len();
    let group_cols: Vec<Expr> = (0..group_len)
        .map(|i| Expr::Column(Column::from(scan_schema.qualified_field(i))))
        .collect();
    let mut final_aggs = Vec::new();
    let mut final_proj = Vec::with_capacity(agg.schema.fields().len());
    for i in 0..group_len {
        let (orig_q, orig_f) = agg.schema.qualified_field(i);
        let col_expr = Expr::Column(Column::from(scan_schema.qualified_field(i)));
        final_proj.push(col_expr.alias_qualified(orig_q.cloned(), orig_f.name()));
    }
    for (i, (pos, kind)) in mapping.iter().enumerate() {
        let (orig_q, orig_f) = agg.schema.qualified_field(group_len + i);
        let target_type = orig_f.data_type().clone();
        match kind {
            PartialKind::Count => {
                let c = Expr::Column(Column::from(scan_schema.qualified_field(group_len + pos)));
                let name = format!("__owc_f_{i}");
                final_aggs.push(sum(c).alias(&name));
                let expr = if group_len == 0 {
                    cast(coalesce(vec![col(&name), lit(0i64)]), target_type)
                } else {
                    cast(col(&name), target_type)
                };
                final_proj.push(expr.alias_qualified(orig_q.cloned(), orig_f.name()));
            }
            PartialKind::Sum => {
                let c = Expr::Column(Column::from(scan_schema.qualified_field(group_len + pos)));
                let name = format!("__owc_f_{i}");
                final_aggs.push(sum(c).alias(&name));
                final_proj.push(
                    cast(col(&name), target_type).alias_qualified(orig_q.cloned(), orig_f.name()),
                );
            }
            PartialKind::Min => {
                let c = Expr::Column(Column::from(scan_schema.qualified_field(group_len + pos)));
                let name = format!("__owc_f_{i}");
                final_aggs.push(min(c).alias(&name));
                final_proj.push(
                    cast(col(&name), target_type).alias_qualified(orig_q.cloned(), orig_f.name()),
                );
            }
            PartialKind::Max => {
                let c = Expr::Column(Column::from(scan_schema.qualified_field(group_len + pos)));
                let name = format!("__owc_f_{i}");
                final_aggs.push(max(c).alias(&name));
                final_proj.push(
                    cast(col(&name), target_type).alias_qualified(orig_q.cloned(), orig_f.name()),
                );
            }
            PartialKind::Avg => {
                let s = Expr::Column(Column::from(scan_schema.qualified_field(group_len + pos)));
                let c = Expr::Column(Column::from(
                    scan_schema.qualified_field(group_len + pos + 1),
                ));
                let s_name = format!("__owc_fs_{i}");
                let c_name = format!("__owc_fc_{i}");
                final_aggs.push(sum(s).alias(&s_name));
                final_aggs.push(sum(c).alias(&c_name));
                let expr = when(
                    coalesce(vec![col(&c_name), lit(0i64)]).eq(lit(0i64)),
                    lit(ScalarValue::Float64(None)),
                )
                .otherwise(
                    cast(col(&s_name), DataType::Float64) / cast(col(&c_name), DataType::Float64),
                )?;
                final_proj
                    .push(cast(expr, target_type).alias_qualified(orig_q.cloned(), orig_f.name()));
            }
        }
    }
    LogicalPlanBuilder::from(scan)
        .aggregate(group_cols, final_aggs)?
        .project(final_proj)?
        .build()
}

fn is_one_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(
            ScalarValue::UInt64(Some(1))
            | ScalarValue::Int64(Some(1))
            | ScalarValue::UInt32(Some(1))
            | ScalarValue::Int32(Some(1)),
            _,
        ) => true,
        Expr::Cast(c) => is_one_literal(&c.expr),
        _ => false,
    }
}

fn column_name_of(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Column(c) => Some(&c.name),
        Expr::Cast(c) => column_name_of(&c.expr),
        _ => None,
    }
}

fn find_top_one_url_window(
    node: &LogicalPlan,
) -> Result<Option<(LogicalPlan, datafusion::logical_expr::Window)>> {
    let LogicalPlan::Filter(filter) = node else {
        return Ok(None);
    };
    let mut cur: &LogicalPlan = &filter.input;
    let mut alias_chain: Vec<&datafusion::logical_expr::Projection> = Vec::new();
    loop {
        match cur {
            LogicalPlan::SubqueryAlias(a) => cur = &a.input,
            LogicalPlan::Projection(p) => {
                alias_chain.push(p);
                cur = &p.input;
            }
            LogicalPlan::Window(w) => {
                let [Expr::WindowFunction(wf)] = w.window_expr.as_slice() else {
                    return Ok(None);
                };
                if wf.fun.name() != "row_number" || !aligned(&w.input) {
                    return Ok(None);
                }
                let [Expr::Column(part)] = wf.params.partition_by.as_slice() else {
                    return Ok(None);
                };
                if part.name != "url" {
                    return Ok(None);
                }
                let wf_field = w.schema.qualified_field(w.input.schema().fields().len());
                let mut rn_name = wf_field.1.name().clone();
                for proj in alias_chain.iter().rev() {
                    let next = proj.expr.iter().find_map(|e| match e {
                        Expr::Column(c) if c.name == rn_name => Some(c.name.clone()),
                        Expr::Alias(a)
                            if matches!(&*a.expr, Expr::Column(c) if c.name == rn_name) =>
                        {
                            Some(a.name.clone())
                        }
                        _ => None,
                    });
                    let Some(next) = next else {
                        return Ok(None);
                    };
                    rn_name = next;
                }
                let has_rn_one =
                    datafusion::logical_expr::utils::split_conjunction(&filter.predicate)
                        .into_iter()
                        .any(|term| {
                            matches!(
                                term,
                                Expr::BinaryExpr(b)
                                    if b.op == Operator::Eq
                                        && ((column_name_of(&b.left) == Some(rn_name.as_str())
                                            && is_one_literal(&b.right))
                                            || (column_name_of(&b.right) == Some(rn_name.as_str())
                                                && is_one_literal(&b.left)))
                            )
                        });
                if !has_rn_one {
                    return Ok(None);
                }
                let input_cols: Vec<Expr> = (0..w.input.schema().fields().len())
                    .map(|i| Expr::Column(Column::from(w.schema.qualified_field(i))))
                    .collect();
                let rn_col = Expr::Column(Column::from(wf_field));
                let one = lit(ScalarValue::UInt64(Some(1)));
                let partial = LogicalPlanBuilder::from(LogicalPlan::Window(w.clone()))
                    .filter(rn_col.eq(one))?
                    .project(input_cols)?
                    .build()?;
                return Ok(Some((partial, w.clone())));
            }
            _ => return Ok(None),
        }
    }
}

fn replace_window_input(node: LogicalPlan, scan: LogicalPlan) -> LogicalPlan {
    match node {
        LogicalPlan::Filter(mut f) => {
            f.input = Arc::new(replace_window_input(Arc::unwrap_or_clone(f.input), scan));
            LogicalPlan::Filter(f)
        }
        LogicalPlan::SubqueryAlias(mut a) => {
            a.input = Arc::new(replace_window_input(Arc::unwrap_or_clone(a.input), scan));
            LogicalPlan::SubqueryAlias(a)
        }
        LogicalPlan::Projection(mut p) => {
            p.input = Arc::new(replace_window_input(Arc::unwrap_or_clone(p.input), scan));
            LogicalPlan::Projection(p)
        }
        LogicalPlan::Window(mut w) => {
            w.input = Arc::new(scan);
            LogicalPlan::Window(w)
        }
        other => other,
    }
}

fn scans_collection(plan: &LogicalPlan, with_subqueries: bool) -> bool {
    let tables = empty_tables();
    let reads = |node: &LogicalPlan| {
        let LogicalPlan::TableScan(scan) = node else {
            return Ok(TreeNodeRecursion::Continue);
        };
        let name = scan.table_name.table();
        let found = search::is_search(scan)
            || tables.iter().any(|(n, _)| *n == name)
            || super::VIEWS.iter().any(|(n, _)| *n == name);
        Ok(if found {
            TreeNodeRecursion::Stop
        } else {
            TreeNodeRecursion::Continue
        })
    };
    let visited = if with_subqueries {
        plan.apply_with_subqueries(reads)
    } else {
        plan.apply(reads)
    };
    !matches!(visited, Ok(TreeNodeRecursion::Continue))
}

pub type Operations = std::collections::BTreeMap<&'static str, u64>;

fn observe(plan: &LogicalPlan, holder: bool, totals: &mut Operations) -> Result<()> {
    plan.apply_with_subqueries(|node| {
        let operation = match (holder, node) {
            (true, LogicalPlan::TableScan(_)) => "holder_scan",
            (true, LogicalPlan::Join(_)) => "holder_capture_join",
            (true, LogicalPlan::Aggregate(_)) => "holder_aggregate",
            (true, LogicalPlan::Distinct(_)) => "holder_distinct",
            (true, LogicalPlan::Window(_)) => "holder_window",
            (true, LogicalPlan::Sort(_)) => "holder_top_k",
            (true, LogicalPlan::Filter(f))
                if f.predicate.exists(|e| Ok(matches!(e, Expr::Like(_))))? =>
            {
                "holder_like"
            }
            (true, LogicalPlan::Filter(_)) => "holder_filter",
            (false, LogicalPlan::Join(_)) => "coordinator_join",
            (false, LogicalPlan::Filter(_)) => "coordinator_filter",
            (false, LogicalPlan::Sort(_)) => "coordinator_sort",
            (false, LogicalPlan::Window(_)) => "coordinator_window",
            (false, LogicalPlan::Aggregate(_)) => "coordinator_aggregate",
            (false, LogicalPlan::Limit(_)) => "coordinator_limit",
            _ => return Ok(TreeNodeRecursion::Continue),
        };
        *totals.entry(operation).or_default() += 1;
        Ok(TreeNodeRecursion::Continue)
    })?;
    Ok(())
}

fn push_fragment(
    partial: &LogicalPlan,
    kind: Kind,
    fragments: &mut Vec<Fragment>,
    operations: &mut Operations,
) -> Result<Option<LogicalPlan>> {
    let stripped = fragment::strip_view_aliases(partial)?;
    let fragment = match Fragment::new(&stripped, kind) {
        Ok(fragment) => fragment,
        Err(error) if matches!(partial, LogicalPlan::TableScan(_)) => return Err(error),
        Err(_) => return Ok(None),
    };
    if fragments.len() >= MAX_INPUTS {
        return plan_err!("SQL input stream limit exceeded");
    }
    observe(&stripped, true, operations)?;
    let stripped_schema = stripped.schema().clone();
    let orig_schema = partial.schema().clone();
    let slot = fragments.len();
    let input = SnapshotExec::new(Arc::new(stripped_schema.as_arrow().clone()), slot);
    fragments.push(fragment);
    let scan = LogicalPlan::TableScan(TableScan {
        table_name: format!("assigned_{slot}").into(),
        source: provider_as_source(Arc::new(input)),
        projection: None,
        projected_schema: stripped_schema.clone(),
        filters: vec![],
        fetch: None,
        skip: None,
        statistics_requests: Default::default(),
    });
    if stripped_schema == orig_schema {
        return Ok(Some(scan));
    }
    let restore: Vec<Expr> = (0..orig_schema.fields().len())
        .map(|i| {
            let col = Expr::Column(Column::from(stripped_schema.qualified_field(i)));
            let (orig_q, orig_f) = orig_schema.qualified_field(i);
            col.alias_qualified(orig_q.cloned(), orig_f.name())
        })
        .collect();
    Ok(Some(
        LogicalPlanBuilder::from(scan).project(restore)?.build()?,
    ))
}

fn assign(
    node: LogicalPlan,
    fragments: &mut Vec<Fragment>,
    operations: &mut Operations,
) -> Result<Transformed<LogicalPlan>> {
    if let LogicalPlan::Aggregate(ref agg) = node
        && let Some((partial, mapping)) = split_aggregate(agg)?
        && let Some(scan) = push_fragment(&partial, Kind::Aggregate, fragments, operations)?
    {
        let combined = combine_aggregate(agg, scan, &mapping)?;
        return Ok(Transformed::new(combined, true, TreeNodeRecursion::Jump));
    }
    if let LogicalPlan::Distinct(Distinct::All(ref inner)) = node
        && aligned(inner)
        && let Some(scan) = push_fragment(&node, Kind::Aggregate, fragments, operations)?
    {
        return Ok(Transformed::new(
            LogicalPlan::Distinct(Distinct::All(Arc::new(scan))),
            true,
            TreeNodeRecursion::Jump,
        ));
    }
    if let Some((partial, _)) = find_top_one_url_window(&node)?
        && let Some(scan) = push_fragment(&partial, Kind::Window, fragments, operations)?
    {
        return Ok(Transformed::new(
            replace_window_input(node, scan),
            true,
            TreeNodeRecursion::Jump,
        ));
    }
    if !can_ship_rows(&node) {
        return Ok(Transformed::no(node));
    }
    let kind = if matches!(node, LogicalPlan::Sort(_)) {
        Kind::TopK
    } else {
        Kind::Rows
    };
    let Some(scan) = push_fragment(&node, kind, fragments, operations)? else {
        return Ok(Transformed::no(node));
    };
    let result = if let LogicalPlan::Sort(mut s) = node {
        s.input = Arc::new(scan);
        LogicalPlan::Sort(s)
    } else {
        scan
    };
    Ok(Transformed::new(result, true, TreeNodeRecursion::Jump))
}

fn has_subquery(plan: &LogicalPlan) -> bool {
    plan.exists(|n| {
        Ok(n.expressions().iter().any(|e| {
            e.exists(|x| {
                Ok(matches!(
                    x,
                    Expr::ScalarSubquery(_) | Expr::InSubquery(_) | Expr::Exists(_)
                ))
            })
            .unwrap_or(true)
        }))
    })
    .unwrap_or(true)
}

impl Question {
    pub fn site(&self) -> Option<String> {
        let plan = if self.reads_collection && !self.needs_rows() {
            &self.original
        } else {
            &self.plan
        };
        if self.strays || has_subquery(plan) {
            None
        } else {
            restriction(plan)
        }
    }

    pub fn searches(&self) -> Vec<String> {
        search::texts(&self.plan).into_iter().collect()
    }

    pub fn with_word_counts(
        mut self,
        searches: &[String],
        counts: &[(WordCounts, std::collections::BTreeSet<u64>)],
    ) -> Result<Self, String> {
        self.plan = search::with_counts(self.plan, |text| {
            let at = searches.iter().position(|search| search == text)?;
            counts.get(at).cloned()
        })
        .map_err(|e| e.to_string())?;
        Ok(self)
    }

    pub fn needs_rows(&self) -> bool {
        scans_collection(&self.plan, true)
    }

    pub fn distribute(self) -> Result<Distributed, String> {
        let columns = self
            .plan
            .schema()
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let mut fragments = Vec::new();
        let mut operations = Operations::new();
        let replace = |node: LogicalPlan| -> Result<Transformed<LogicalPlan>> {
            let node = assign(node, &mut fragments, &mut operations)?;
            if node.transformed {
                return Ok(node);
            }
            crate::css::apart(node.data)
        };
        let upper = self
            .plan
            .transform_down_with_subqueries(replace)
            .map_err(|e| e.to_string())?
            .data;
        if scans_collection(&upper, true) {
            return Err("missing SQL input assignment".into());
        }
        observe(&upper, false, &mut operations).map_err(|e| e.to_string())?;
        Ok(Distributed {
            operations,
            upper,
            fragments,
            columns,
            context: self.context,
        })
    }
}

pub struct Distributed {
    pub operations: Operations,
    pub fragments: Vec<Fragment>,
    upper: LogicalPlan,
    columns: Vec<String>,
    context: SessionContext,
}

pub struct Holder {
    pub operations: Operations,
    pub worker: Worker,
    pub costs: Vec<Cost>,
}

pub async fn holder(
    fragments: &[Fragment],
    segments: Vec<SegmentFiles>,
    limits: QueryLimits,
    guard: &Arc<ReaderGuard>,
    message_bytes: usize,
    indexer: String,
) -> Result<Holder, String> {
    let (context, _, pending) = over_segments(segments, limits, guard, None, &[], None).await?;
    make_holder(
        fragments,
        context,
        pending,
        limits,
        Some(message_bytes.min(MAX_MESSAGE)),
        indexer,
    )
    .await
}

async fn make_holder(
    fragments: &[Fragment],
    context: SessionContext,
    pending: bool,
    limits: QueryLimits,
    message_bytes: Option<usize>,
    indexer: String,
) -> Result<Holder, String> {
    if pending {
        return Err("SQL snapshot contains unfinished rows".into());
    }
    let mut operations = Operations::new();
    let mut costs = Vec::new();
    let mut plans = Vec::new();
    for fragment in fragments {
        let plan = fragment.bind(&context).await.map_err(|e| e.to_string())?;
        observe(&plan, true, &mut operations).map_err(|e| e.to_string())?;
        let physical = context
            .state()
            .create_physical_plan(&plan)
            .await
            .map_err(|e| limits.said(&e))?;
        let cost = Cost::new(physical.clone(), &context);
        plans.push((physical, cost.failure.clone()));
        costs.push(cost);
    }
    let bound = Arc::new(Bound {
        plans,
        message_bytes,
        indexer,
        context: context.task_ctx(),
    });
    let worker =
        Worker::from_session_builder(move |ctx: datafusion_distributed::WorkerQueryContext| {
            let bound = bound.clone();
            async move {
                let mut state = ctx.builder.with_distributed_user_codec(Codec).build();
                state.config_mut().set_extension(bound);
                Ok(state)
            }
        })
        .with_runtime_env(context.runtime_env());
    Ok(Holder {
        worker,
        costs,
        operations,
    })
}

impl Distributed {
    pub async fn local(
        &self,
        segments: Vec<SegmentFiles>,
        limits: QueryLimits,
        guard: &Arc<ReaderGuard>,
    ) -> Result<Holder, String> {
        let (context, _, pending) =
            over_segments(segments, limits, guard, Some(&self.context), &[], None).await?;
        make_holder(
            &self.fragments,
            context,
            pending,
            limits,
            None,
            String::new(),
        )
        .await
    }

    pub async fn execute(
        self,
        remotes: Vec<(Url, BoxCloneSyncChannel)>,
        local: Option<(Url, Worker)>,
        limits: QueryLimits,
        deadline: Instant,
        guard: Arc<ReaderGuard>,
    ) -> Result<Answer, String> {
        let (plan, ctx) = self
            .physical(remotes, local, limits)
            .await
            .map_err(|e| limits.said(&e))?;
        let batches = execute_stream(plan.clone(), ctx.task_ctx()).map_err(|e| limits.said(&e))?;
        Ok(Answer {
            columns: self.columns,
            batches,
            limits,
            deadline,
            unreadable: None,
            _guard: guard,
            cost: Cost::new(plan, &ctx),
        })
    }

    async fn physical(
        &self,
        remotes: Vec<(Url, BoxCloneSyncChannel)>,
        local: Option<(Url, Worker)>,
        limits: QueryLimits,
    ) -> Result<(Arc<dyn ExecutionPlan>, SessionContext)> {
        if self.fragments.is_empty() {
            let plan = self
                .context
                .state()
                .create_physical_plan(&self.upper)
                .await?;
            return Ok((plan, self.context.clone()));
        }
        let mut urls: Vec<_> = remotes.iter().map(|(u, _)| u.clone()).collect();
        let mut config = self
            .context
            .state()
            .config()
            .clone()
            .with_target_partitions(1);
        if let Some((url, worker)) = local {
            urls.push(url.clone());
            config =
                config.with_distributed_local_worker_context(worker.to_local_worker_context(url));
        }
        let tasks = urls.len();
        if tasks == 0 {
            return plan_err!("missing SQL workers");
        }
        config = config
            .with_distributed_user_codec(Codec)
            .with_distributed_worker_resolver(Holders(urls))
            .with_distributed_channel_resolver(Channels(remotes))
            .with_distributed_route_task_handler(task::Route)
            .with_distributed_dynamic_filter_collection(false)?
            .with_distributed_remote_dynamic_filters(false)?
            .with_distributed_worker_connection_buffer_budget_bytes(
                (limits.memory / 8 / tasks / self.fragments.len()).clamp(1, 4 << 20),
            )?;
        DistributedConfig::from_config_options_mut(config.options_mut())?
            .max_coordinator_channel_retries = 0;
        let ctx = SessionContext::new_with_config_rt(config, self.context.runtime_env());
        let upper = DefaultPhysicalPlanner::default()
            .create_physical_plan(&self.upper, &ctx.state())
            .await?;
        Ok((upper, ctx))
    }
}

#[cfg(test)]
#[tokio::test]
async fn pushes_timestamps_aggregates_subtree_joins_projections_and_pages_windows_to_holders() {
    let limits = QueryLimits::of_this_machine().unwrap();
    let agg = question(
        "SELECT http_status, count(*), avg(byte_length) FROM captures WHERE site = 'example.com' AND observed_at >= '2026-01-01' GROUP BY http_status",
        limits,
    )
    .await
    .unwrap()
    .distribute()
    .unwrap();
    assert!(
        agg.operations.contains_key("holder_aggregate"),
        "{:?}",
        agg.operations
    );
    assert!(
        agg.operations.contains_key("holder_filter"),
        "{:?}",
        agg.operations
    );
    assert!(
        !agg.operations.contains_key("coordinator_filter"),
        "{:?}",
        agg.operations
    );

    let subtree = question(
        "SELECT d.capture_id, l.target_url FROM dom d JOIN links l ON d.capture_id = l.capture_id AND l.node_index BETWEEN d.node_index AND d.subtree_end_index WHERE d.name = 'nav' LIMIT 50",
        limits,
    )
    .await
    .unwrap()
    .distribute()
    .unwrap();
    assert!(
        subtree.operations.contains_key("holder_capture_join"),
        "{:?}",
        subtree.operations
    );
    assert!(
        !subtree.operations.contains_key("coordinator_join"),
        "{:?}",
        subtree.operations
    );

    let pages = question(
        "SELECT url, capture_id FROM pages WHERE site = 'example.com'",
        limits,
    )
    .await
    .unwrap()
    .distribute()
    .unwrap();
    assert!(
        pages.operations.contains_key("holder_window"),
        "{:?}",
        pages.operations
    );
}
