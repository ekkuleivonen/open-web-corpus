mod fragment;
mod sites;
mod task;

use std::sync::Arc;

use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{Result, ScalarValue, plan_err};
use datafusion::datasource::provider_as_source;
use datafusion::functions::core::expr_fn::coalesce;
use datafusion::functions_aggregate::expr_fn::sum;
use datafusion::logical_expr::{Expr, LogicalPlan, LogicalPlanBuilder, Operator, TableScan};
use datafusion::physical_plan::{ExecutionPlan, execute_stream};
use datafusion::physical_planner::{DefaultPhysicalPlanner, PhysicalPlanner};
use datafusion::prelude::{SessionContext, col, lit};
use datafusion_distributed::{DistributedConfig, DistributedExt};
use owc_store::{PartFiles, ReaderGuard};
use tokio::time::Instant;
use url::Url;

use super::{Answer, QueryLimits, context_over, empty_tables, only_questions, over_parts, session};
pub use datafusion_distributed::{Worker, grpc::BoxCloneSyncChannel};
pub use fragment::Fragment;
use fragment::{aligned, can_ship};
use task::{Bound, Channels, Codec, Holders, SnapshotExec};
pub use task::{Cost, MAX_MESSAGE, task_bytes};

pub const MAX_INPUTS: usize = 32;

pub struct Question {
    pub reads_collection: bool,
    site: Option<String>,
    sites: Option<std::collections::BTreeSet<String>>,
    plan: LogicalPlan,
    context: SessionContext,
}

pub async fn question(sql: &str, limits: QueryLimits) -> Result<Question, String> {
    let context = context_over(session(limits, 0)?, empty_tables()).await?;
    context
        .register_table("crawls", super::crawls::table(&[])?)
        .map_err(|e| e.to_string())?;
    let frame = context
        .sql_with_options(sql, only_questions())
        .await
        .map_err(|e| limits.said(&e))?;
    let reads_collection = scans_collection(frame.logical_plan());
    let plan = context
        .state()
        .optimize(frame.logical_plan())
        .map_err(|e| limits.said(&e))?;
    let site = if reads_collection && !scans_collection(&plan) {
        site(frame.logical_plan())
    } else {
        site(&plan)
    };
    let sites = if has_subquery(frame.logical_plan()) {
        None
    } else if let Some(sites) = sites::sites(frame.logical_plan(), &[]) {
        Some(sites)
    } else {
        let mut views = Vec::new();
        for (name, _) in super::VIEWS {
            let table = context
                .table_provider(*name)
                .await
                .map_err(|e| limits.said(&e))?;
            if let Some(view) = table.get_logical_plan() {
                views.push(view.into_owned());
            }
        }
        sites::sites(frame.logical_plan(), &views).or_else(|| sites::sites(&plan, &[]))
    };
    Ok(Question {
        reads_collection,
        sites,
        site,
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

fn counts_rows(plan: &LogicalPlan) -> bool {
    let LogicalPlan::Aggregate(a) = plan else {
        return false;
    };
    let [expr] = a.aggr_expr.as_slice() else {
        return false;
    };
    let Expr::AggregateFunction(f) = expr.clone().unalias() else {
        return false;
    };
    a.group_expr.is_empty()
        && f.func.name() == "count"
        && !f.params.distinct
        && f.params.filter.is_none()
        && matches!(f.params.args.as_slice(), [Expr::Literal(v,_)] if !v.is_null())
}

fn scans_collection(plan: &LogicalPlan) -> bool {
    use datafusion::common::tree_node::TreeNodeRecursion::*;
    let tables = empty_tables();
    !matches!(
        plan.apply_with_subqueries(|n| {
            if let LogicalPlan::TableScan(scan) = n {
                let name = scan.table_name.table();
                if tables.iter().any(|(n, _)| *n == name)
                    || super::VIEWS.iter().any(|(n, _)| *n == name)
                {
                    return Ok(Stop);
                }
            }
            Ok(Continue)
        }),
        Ok(Continue)
    )
}

pub type Operations = std::collections::BTreeMap<&'static str, u64>;

fn observe(plan: &LogicalPlan, holder: bool, totals: &mut Operations) -> Result<()> {
    plan.apply_with_subqueries(|node| {
        let operation = match (holder, node) {
            (true, LogicalPlan::TableScan(_)) => "holder_scan",
            (true, LogicalPlan::Join(_)) => "holder_capture_join",
            (true, LogicalPlan::Aggregate(_)) => "holder_count",
            (true, LogicalPlan::Sort(_)) => "holder_top_k",
            (true, LogicalPlan::Filter(f))
                if f.predicate.exists(|e| Ok(matches!(e, Expr::Like(_))))? =>
            {
                "holder_like"
            }
            (true, LogicalPlan::Filter(_)) => "holder_filter",
            (false, LogicalPlan::TableScan(s)) if s.table_name.table() == "crawls" => {
                "coordinator_crawls"
            }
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

fn assign(
    node: LogicalPlan,
    fragments: &mut Vec<Fragment>,
    operations: &mut Operations,
) -> Result<Transformed<LogicalPlan>> {
    let count = counts_rows(&node) && aligned(node.inputs()[0]);
    let input = if count { node.inputs()[0] } else { &node };
    if !can_ship(input) {
        return Ok(Transformed::no(node));
    }
    let fragment = match Fragment::new(input, count) {
        Ok(fragment) => fragment,
        Err(error) if matches!(node, LogicalPlan::TableScan(_)) => return Err(error),
        Err(_) => return Ok(Transformed::no(node)),
    };
    if fragments.len() >= MAX_INPUTS {
        return plan_err!("SQL input stream limit exceeded");
    }
    observe(&node, true, operations)?;
    let schema = node.schema().clone();
    let slot = fragments.len();
    let input = SnapshotExec::new(Arc::new(schema.as_arrow().clone()), slot);
    fragments.push(fragment);
    let scan = LogicalPlan::TableScan(TableScan {
        table_name: format!("assigned_{slot}").into(),
        source: provider_as_source(Arc::new(input)),
        projection: None,
        projected_schema: schema.clone(),
        filters: vec![],
        fetch: None,
        skip: None,
        statistics_requests: Default::default(),
    });
    let result = if count {
        let (qualifier, field) = schema.qualified_field(0);
        let partial = Expr::Column((qualifier, field).into());
        LogicalPlanBuilder::from(scan)
            .aggregate(Vec::<Expr>::new(), [sum(partial).alias("total")])?
            .project([coalesce(vec![col("total"), lit(0i64)])
                .alias_qualified(qualifier.cloned(), field.name())])?
            .build()?
    } else if let LogicalPlan::Sort(mut s) = node {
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

fn site(plan: &LogicalPlan) -> Option<String> {
    if has_subquery(plan) {
        None
    } else {
        restriction(plan)
    }
}

impl Question {
    pub fn sites(&self) -> Option<&std::collections::BTreeSet<String>> {
        self.sites.as_ref()
    }
    pub fn site(&self) -> Option<String> {
        self.site.clone()
    }

    pub fn needs_rows(&self) -> bool {
        scans_collection(&self.plan)
    }

    pub fn distribute(
        self,
        summaries: &[owc_crawl::index::Summary],
    ) -> Result<Distributed, String> {
        let crawls = provider_as_source(super::crawls::table(summaries)?);
        let columns = self
            .plan
            .schema()
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let mut fragments = Vec::new();
        let mut operations = Operations::new();
        let replace = |mut node: LogicalPlan| -> Result<Transformed<LogicalPlan>> {
            if let LogicalPlan::TableScan(scan) = &mut node
                && scan.table_name.table() == "crawls"
            {
                scan.source = crawls.clone();
                return Ok(Transformed::yes(node));
            }
            assign(node, &mut fragments, &mut operations)
        };
        let upper = self
            .plan
            .transform_down_with_subqueries(replace)
            .map_err(|e| e.to_string())?
            .data;
        if scans_collection(&upper) {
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
    parts: Vec<PartFiles>,
    limits: QueryLimits,
    guard: &Arc<ReaderGuard>,
    message_bytes: usize,
) -> Result<Holder, String> {
    let (context, pending) = over_parts(parts, limits, guard, None).await?;
    make_holder(
        fragments,
        context,
        pending,
        limits,
        Some(message_bytes.min(MAX_MESSAGE)),
    )
    .await
}

async fn make_holder(
    fragments: &[Fragment],
    context: SessionContext,
    pending: bool,
    limits: QueryLimits,
    message_bytes: Option<usize>,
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
        parts: Vec<PartFiles>,
        limits: QueryLimits,
        guard: &Arc<ReaderGuard>,
    ) -> Result<Holder, String> {
        let (context, pending) = over_parts(parts, limits, guard, Some(&self.context)).await?;
        make_holder(&self.fragments, context, pending, limits, None).await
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
            rows_pending: false,
            columns: self.columns,
            batches,
            limits,
            deadline,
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
