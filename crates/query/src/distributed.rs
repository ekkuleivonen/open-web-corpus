mod fragment;
mod task;

use std::sync::Arc;

use datafusion::common::tree_node::{Transformed, TreeNode};
use datafusion::common::{Result, ScalarValue, plan_err};
use datafusion::datasource::provider_as_source;
use datafusion::functions_aggregate::expr_fn::sum;
use datafusion::logical_expr::{Expr, LogicalPlan, Operator, TableScan};
use datafusion::physical_plan::coalesce_partitions::CoalescePartitionsExec;
use datafusion::physical_plan::{ExecutionPlan, ExecutionPlanProperties};
use datafusion::physical_planner::{DefaultPhysicalPlanner, PhysicalPlanner};
use datafusion::prelude::SessionContext;
use datafusion_distributed::{
    DistributedConfig, DistributedExec, DistributedExt, NetworkBoundary, NetworkCoalesceExec,
    Stage, create_distributed_plan,
};
use owc_store::{PartFiles, ReaderGuard};
use tokio::time::Instant;
use url::Url;

use super::{Answer, QueryLimits, context_over, empty_tables, only_questions, over_parts, session};
pub use datafusion_distributed::{Worker, grpc::BoxCloneSyncChannel};
pub use fragment::Fragment;
use fragment::{aligned, can_ship};
use task::{Bound, Channels, Codec, Holders, SnapshotExec};
pub use task::{Cost, MAX_MESSAGE, task_bytes};

pub struct Question {
    pub reads_collection: bool,
    plan: LogicalPlan,
    context: SessionContext,
}

pub async fn question(sql: &str, limits: QueryLimits) -> Result<Question, String> {
    let context = context_over(session(limits, 0)?, empty_tables()).await?;
    let frame = context
        .sql_with_options(sql, only_questions())
        .await
        .map_err(|e| limits.said(&e))?;
    let reads_collection = scans_collection(frame.logical_plan());
    let plan = frame.into_optimized_plan().map_err(|e| limits.said(&e))?;
    Ok(Question {
        reads_collection,
        plan,
        context,
    })
}

fn direct_scan(plan: &LogicalPlan) -> bool {
    match plan {
        LogicalPlan::TableScan(s) => s.table_name.table() == "captures",
        LogicalPlan::SubqueryAlias(a) => direct_scan(&a.input),
        LogicalPlan::Projection(p) => {
            p.expr.iter().all(|e| matches!(e, Expr::Column(_))) && direct_scan(&p.input)
        }
        _ => false,
    }
}

fn restriction(plan: &LogicalPlan) -> Option<String> {
    if let LogicalPlan::Filter(filter) = plan
        && direct_scan(&filter.input)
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
        LogicalPlan::Join(_) if !aligned(plan) => None,
        LogicalPlan::Projection(_)
        | LogicalPlan::Filter(_)
        | LogicalPlan::Join(_)
        | LogicalPlan::Window(_)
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

impl Question {
    fn has_subquery(&self) -> bool {
        self.plan
            .exists(|n| {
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

    pub fn site(&self) -> Option<String> {
        if self.has_subquery() {
            None
        } else {
            restriction(&self.plan)
        }
    }

    pub fn needs_rows(&self) -> bool {
        scans_collection(&self.plan)
    }

    pub fn distribute(self) -> Result<Distributed, String> {
        if self.has_subquery() {
            return Err("unsupported remote SQL subquery".into());
        }
        let mut source = &self.plan;
        let (fragment, count) = loop {
            let count = counts_rows(source) && aligned(source.inputs()[0]);
            if count || can_ship(source) {
                let input = if count { source.inputs()[0] } else { source };
                match Fragment::new(input, count) {
                    Ok(fragment) => break (fragment, count),
                    Err(e) if source.inputs().len() != 1 => return Err(e.to_string()),
                    Err(_) => (),
                }
            }
            if !matches!(
                source,
                LogicalPlan::Projection(_)
                    | LogicalPlan::SubqueryAlias(_)
                    | LogicalPlan::Filter(_)
                    | LogicalPlan::Limit(_)
                    | LogicalPlan::Aggregate(_)
                    | LogicalPlan::Window(_)
                    | LogicalPlan::Sort(_)
                    | LogicalPlan::Distinct(_)
            ) {
                return Err(match source {
                    LogicalPlan::Explain(_) | LogicalPlan::Analyze(_) => "unsupported remote SQL plan: EXPLAIN requires local coverage",
                    _ => "unsupported remote SQL plan: expected one scan or an aligned capture_id join",
                }.into());
            }
            source = source.inputs()[0];
        };
        let columns = self
            .plan
            .schema()
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let replace = |node: LogicalPlan| -> Result<Transformed<LogicalPlan>> {
            if &node != source {
                return Ok(Transformed::no(node));
            }
            let schema = node.schema().clone();
            let input = SnapshotExec::new(Arc::new(schema.as_arrow().clone()));
            let scan = LogicalPlan::TableScan(TableScan {
                table_name: "assigned".into(),
                source: provider_as_source(Arc::new(input)),
                projection: None,
                projected_schema: schema.clone(),
                filters: vec![],
                fetch: None,
                skip: None,
                statistics_requests: Default::default(),
            });
            let result = if count && let LogicalPlan::Aggregate(mut a) = node {
                let name = schema.field(0).name();
                a.input = Arc::new(scan);
                a.aggr_expr = vec![sum(Expr::Column(schema.qualified_field(0).into())).alias(name)];
                LogicalPlan::Aggregate(a)
            } else if let LogicalPlan::Sort(mut s) = node {
                s.input = Arc::new(scan);
                LogicalPlan::Sort(s)
            } else {
                scan
            };
            Ok(Transformed::yes(result))
        };
        let upper = self
            .plan
            .clone()
            .transform_down(replace)
            .map_err(|e| e.to_string())?
            .data;
        Ok(Distributed {
            upper,
            fragment,
            columns,
            context: self.context,
        })
    }
}

pub struct Distributed {
    pub fragment: Fragment,
    upper: LogicalPlan,
    columns: Vec<String>,
    context: SessionContext,
}

pub struct Holder {
    pub worker: Worker,
    pub cost: Cost,
}

pub async fn holder(
    fragment: &Fragment,
    parts: Vec<PartFiles>,
    limits: QueryLimits,
    guard: &Arc<ReaderGuard>,
) -> Result<Holder, String> {
    let (context, pending) = over_parts(parts, limits, guard, None).await?;
    make_holder(fragment, context, pending, limits, true).await
}

async fn make_holder(
    fragment: &Fragment,
    context: SessionContext,
    pending: bool,
    limits: QueryLimits,
    remote: bool,
) -> Result<Holder, String> {
    if pending {
        return Err("SQL snapshot contains unfinished rows".into());
    }
    let plan = fragment.bind(&context).await.map_err(|e| e.to_string())?;
    let physical = context
        .state()
        .create_physical_plan(&plan)
        .await
        .map_err(|e| limits.said(&e))?;
    let cost = Cost::new(physical.clone(), &context);
    let bound = Arc::new(Bound {
        plan: physical,
        context: context.task_ctx(),
        remote: remote.then(|| cost.failure.clone()),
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
    Ok(Holder { worker, cost })
}

impl Distributed {
    pub async fn local(
        &self,
        parts: Vec<PartFiles>,
        limits: QueryLimits,
        guard: &Arc<ReaderGuard>,
    ) -> Result<Holder, String> {
        let (context, pending) = over_parts(parts, limits, guard, Some(&self.context)).await?;
        make_holder(&self.fragment, context, pending, limits, false).await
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
        let batches = plan
            .execute(0, ctx.task_ctx())
            .map_err(|e| limits.said(&e))?;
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
                (limits.memory / 8 / tasks).clamp(1, 4 << 20),
            )?;
        DistributedConfig::from_config_options_mut(config.options_mut())?
            .max_coordinator_channel_retries = 0;
        let ctx = SessionContext::new_with_config_rt(config, self.context.runtime_env());
        let upper = DefaultPhysicalPlanner::default()
            .create_physical_plan(&self.upper, &ctx.state())
            .await?;
        let mut scans = 0;
        let plan = upper
            .transform_up(|input| {
                if !input.is::<SnapshotExec>() {
                    return Ok(Transformed::no(input));
                }
                scans += 1;
                let boundary = NetworkCoalesceExec::try_new(input, tasks, 1)?;
                let mut stage = boundary.input_stage().clone();
                let Stage::Local(s) = &mut stage else {
                    return plan_err!("unexpected remote SQL stage");
                };
                s.query_id = uuid::Uuid::new_v4();
                s.num = 1;
                let network = boundary.with_input_stage(stage)?;
                Ok(Transformed::yes(Arc::new(CoalescePartitionsExec::new(
                    network,
                ))))
            })?
            .data;
        if scans != 1 || plan.output_partitioning().partition_count() != 1 {
            return plan_err!("unsupported remote SQL plan");
        }
        let plan: Arc<dyn ExecutionPlan> = if tasks == 1 {
            Arc::new(DistributedExec::new(plan).with_metrics_collection(true))
        } else {
            create_distributed_plan(plan, &ctx.state()).await?
        };
        if !plan.is::<DistributedExec>() {
            return plan_err!("SQL plan could not be distributed");
        }
        Ok((plan, ctx))
    }
}
