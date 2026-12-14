use async_trait::async_trait;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::tree_node::{TreeNode, TreeNodeRecursion};
use datafusion::common::{Result, exec_err, plan_err};
use datafusion::execution::{
    SendableRecordBatchStream, TaskContext,
    memory_pool::{MemoryPool, PeakRecordingPool},
};
use datafusion::logical_expr::{Expr, TableType};
use datafusion::physical_expr::{EquivalenceProperties, PhysicalExpr};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, Partitioning, PlanProperties, displayable,
    execute_stream,
};
use datafusion_distributed::{
    ChannelResolver, RouteTaskEvent, RouteTaskEventResponse, RouteTaskHandler, WorkerChannel,
    WorkerResolver,
    grpc::{BoxCloneSyncChannel, create_worker_client},
};
use datafusion_proto::physical_plan::{PhysicalExtensionCodec, PhysicalProtoConverterExtension};
use std::{fmt, sync::Arc};
use url::Url;

pub(super) struct Holders(pub Vec<Url>);
impl WorkerResolver for Holders {
    fn get_urls(&self) -> Result<Vec<Url>> {
        Ok(self.0.clone())
    }
}

pub(super) struct Route;
#[async_trait]
impl RouteTaskHandler for Route {
    async fn handle(&self, ev: RouteTaskEvent<'_>) -> Option<Result<RouteTaskEventResponse>> {
        Some(
            async {
                let urls = ev.worker_resolver.get_urls()?;
                if ev.task_count != urls.len() || !ev.task_specialized_plan.is::<SnapshotExec>() {
                    return plan_err!("unassigned SQL task");
                }
                ev.dialer.dial(urls[ev.task_key.task_number].clone()).await
            }
            .await,
        )
    }
}

pub(super) struct Channels(pub Vec<(Url, BoxCloneSyncChannel)>);
#[async_trait]
impl ChannelResolver for Channels {
    async fn get_worker_client_for_url(&self, url: &Url) -> Result<Box<dyn WorkerChannel>> {
        let Some((_, channel)) = self.0.iter().find(|(u, _)| u == url) else {
            return exec_err!("unassigned SQL worker");
        };
        Ok(create_worker_client(channel.clone()))
    }
}

pub(super) struct Bound {
    pub plan: Arc<dyn ExecutionPlan>,
    pub context: Arc<TaskContext>,
}

#[derive(Debug, Clone)]
pub(super) struct SnapshotExec(Arc<PlanProperties>);
impl SnapshotExec {
    pub fn new(schema: SchemaRef) -> Self {
        Self(Arc::new(PlanProperties::new(
            EquivalenceProperties::new(schema),
            Partitioning::UnknownPartitioning(1),
            EmissionType::Incremental,
            Boundedness::Bounded,
        )))
    }
}

#[async_trait]
impl TableProvider for SnapshotExec {
    fn schema(&self) -> SchemaRef {
        ExecutionPlan::schema(self)
    }
    fn table_type(&self) -> TableType {
        TableType::Base
    }
    async fn scan(
        &self,
        _: &dyn Session,
        projection: Option<&[usize]>,
        filters: &[Expr],
        limit: Option<usize>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        if projection.is_some() || !filters.is_empty() || limit.is_some() {
            return plan_err!("unexpected pushdown across SQL exchange");
        }
        Ok(Arc::new(self.clone()))
    }
}
impl DisplayAs for SnapshotExec {
    fn fmt_as(&self, _: DisplayFormatType, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "AssignedSnapshotExec")
    }
}
impl ExecutionPlan for SnapshotExec {
    fn name(&self) -> &str {
        "AssignedSnapshotExec"
    }
    fn properties(&self) -> &Arc<PlanProperties> {
        &self.0
    }
    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        vec![]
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
            return plan_err!("unexpected snapshot children");
        }
        Ok(self)
    }
    fn execute(
        &self,
        partition: usize,
        ctx: Arc<TaskContext>,
    ) -> Result<SendableRecordBatchStream> {
        let Some(bound) = ctx.session_config().get_extension::<Bound>() else {
            return exec_err!("no SQL snapshot assigned");
        };
        if partition != 0 {
            return exec_err!("invalid SQL partition");
        }
        execute_stream(bound.plan.clone(), bound.context.clone())
    }
}

const ASSIGNED: &[u8] = b"\x00owc:assigned:1";
#[derive(Debug)]
pub(super) struct Codec;
impl PhysicalExtensionCodec for Codec {
    fn try_encode(
        &self,
        node: Arc<dyn ExecutionPlan>,
        buf: &mut Vec<u8>,
        _: &dyn PhysicalProtoConverterExtension,
    ) -> Result<()> {
        if !node.is::<SnapshotExec>() {
            return plan_err!("unassigned SQL operation");
        }
        buf.extend_from_slice(ASSIGNED);
        Ok(())
    }
    fn try_decode(
        &self,
        buf: &[u8],
        inputs: &[Arc<dyn ExecutionPlan>],
        ctx: &TaskContext,
        _: &dyn PhysicalProtoConverterExtension,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        if buf != ASSIGNED || !inputs.is_empty() {
            return plan_err!("unexpected SQL operation");
        }
        let Some(bound) = ctx.session_config().get_extension::<Bound>() else {
            return plan_err!("missing SQL snapshot");
        };
        Ok(Arc::new(SnapshotExec::new(bound.plan.schema())))
    }
}

pub fn task_bytes() -> Result<Vec<u8>> {
    let plan = SnapshotExec::new(Arc::new(datafusion::arrow::datatypes::Schema::empty()));
    use datafusion_distributed::{DistributedExt, MaybeEncoded};
    let config = datafusion::prelude::SessionConfig::new().with_distributed_user_codec(Codec);
    let ctx = Arc::new(TaskContext::default().with_session_config(config));
    MaybeEncoded::<Arc<dyn ExecutionPlan>>::Decoded(Arc::new(plan)).encode(&ctx)
}

#[derive(Clone)]
pub struct Cost {
    plan: Arc<dyn ExecutionPlan>,
    pool: Arc<dyn MemoryPool>,
}
impl Cost {
    pub(crate) fn new(
        plan: Arc<dyn ExecutionPlan>,
        ctx: &datafusion::prelude::SessionContext,
    ) -> Self {
        Self {
            plan,
            pool: ctx.runtime_env().memory_pool.clone(),
        }
    }
    pub fn display(&self) -> String {
        displayable(self.plan.as_ref()).indent(false).to_string()
    }
    pub fn measurements(&self) -> (usize, usize, usize) {
        let memory = PeakRecordingPool::from_pool(self.pool.as_ref())
            .map_or(0, PeakRecordingPool::max_reserved);
        let mut spills = 0;
        let _ = self.plan.apply(|node| {
            if let Some(metrics) = node.metrics() {
                spills += metrics.spilled_bytes().unwrap_or_default();
            }
            Ok(TreeNodeRecursion::Continue)
        });
        (
            self.plan
                .metrics()
                .and_then(|m| m.output_rows())
                .unwrap_or_default(),
            memory,
            spills,
        )
    }
}
