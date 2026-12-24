use async_trait::async_trait;
use datafusion::arrow::{datatypes::SchemaRef, record_batch::RecordBatch};
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::DataFusionError;
use datafusion::common::tree_node::{TreeNode, TreeNodeRecursion};
use datafusion::common::{Result, exec_err, plan_err};
use datafusion::execution::{
    SendableRecordBatchStream, TaskContext,
    memory_pool::{MemoryPool, PeakRecordingPool},
};
use datafusion::logical_expr::{Expr, TableType};
use datafusion::physical_expr::{EquivalenceProperties, PhysicalExpr};
use datafusion::physical_plan::coalesce_partitions::CoalescePartitionsExec;
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, Partitioning, PlanProperties, displayable,
    execute_stream,
};
use datafusion_distributed::{
    ChannelResolver, DistributedExec, DistributedExt, DistributedGetterExt, NetworkBoundary,
    NetworkCoalesceExec, RouteTaskEvent, RouteTaskEventResponse, RouteTaskHandler, Stage,
    WorkerChannel, WorkerResolver,
    grpc::{BoxCloneSyncChannel, create_worker_client},
};
use datafusion_proto::physical_plan::{PhysicalExtensionCodec, PhysicalProtoConverterExtension};
use futures::{StreamExt, TryStreamExt, stream};
use std::{
    fmt,
    sync::{Arc, OnceLock},
};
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

type Failure = Arc<OnceLock<&'static str>>;

pub const COULD_NOT_READ: &str = "could not read its saved data";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unreadable {
    Here,
    Indexer(String),
}

pub fn unreadable(error: &DataFusionError) -> Option<Unreadable> {
    let root = error.find_root();
    match root {
        DataFusionError::IoError(_) => return Some(Unreadable::Here),
        DataFusionError::External(error) if error.is::<std::io::Error>() => {
            return Some(Unreadable::Here);
        }
        DataFusionError::ArrowError(..) => return None,
        _ => {}
    }
    let said = root.to_string();
    let (before, _) = said.split_once(&format!(" {COULD_NOT_READ}"))?;
    let (_, indexer) = before.rsplit_once("indexer ")?;
    Some(Unreadable::Indexer(indexer.to_owned()))
}

pub(super) struct Bound {
    pub plans: Vec<(Arc<dyn ExecutionPlan>, Failure)>,
    pub message_bytes: Option<usize>,
    pub indexer: String,
    pub context: Arc<TaskContext>,
}

pub const MAX_MESSAGE: usize = 16 << 20;

fn flight_batches(batch: RecordBatch, limit: usize, out: &mut Vec<RecordBatch>) -> Result<()> {
    let target = limit.min(4 << 20);
    if batch.get_array_memory_size() > target {
        let mut bytes = 0;
        for column in batch.columns() {
            bytes += column.to_data().get_slice_memory_size()?;
        }
        if bytes > target && batch.num_rows() > 1 {
            let mid = batch.num_rows() / 2;
            flight_batches(batch.slice(0, mid), limit, out)?;
            return flight_batches(batch.slice(mid, batch.num_rows() - mid), limit, out);
        }
        if bytes > limit {
            return exec_err!("SQL row exceeds the worker message limit");
        }
    }
    out.push(batch);
    Ok(())
}

fn worker_error(
    error: DataFusionError,
    failure: &OnceLock<&'static str>,
    indexer: &str,
) -> DataFusionError {
    if unreadable(&error) == Some(Unreadable::Here) {
        let _ = failure.set("failed");
        return DataFusionError::Execution(format!("indexer {indexer} {COULD_NOT_READ}"));
    }
    let (outcome, message) = match error.find_root() {
        _ if error
            .to_string()
            .contains("datafusion.runtime.max_temp_directory_size") =>
        {
            ("scratch", "worker SQL temporary storage limit exceeded")
        }
        DataFusionError::ResourcesExhausted(_) => ("memory", "worker SQL memory limit exceeded"),
        DataFusionError::Execution(s) if s == "SQL row exceeds the worker message limit" => {
            ("message", "SQL row exceeds the worker message limit")
        }
        _ => (
            "failed",
            "worker could not read or process the assigned SQL snapshot",
        ),
    };
    let _ = failure.set(outcome);
    DataFusionError::Execution(message.into())
}

#[derive(Debug, Clone)]
pub(super) struct SnapshotExec {
    properties: Arc<PlanProperties>,
    slot: usize,
}
impl SnapshotExec {
    pub fn new(schema: SchemaRef, slot: usize) -> Self {
        Self {
            slot,
            properties: Arc::new(PlanProperties::new(
                EquivalenceProperties::new(schema),
                Partitioning::UnknownPartitioning(1),
                EmissionType::Incremental,
                Boundedness::Bounded,
            )),
        }
    }

    fn receive(&self, ctx: Arc<TaskContext>) -> Result<SendableRecordBatchStream> {
        let tasks = ctx
            .session_config()
            .get_distributed_worker_resolver()?
            .get_urls()?
            .len();
        let boundary = NetworkCoalesceExec::try_new(Arc::new(self.clone()), tasks, 1)?;
        let mut stage = boundary.input_stage().clone();
        let Stage::Local(s) = &mut stage else {
            return plan_err!("unexpected SQL stage");
        };
        s.query_id = uuid::Uuid::new_v4();
        s.num = self.slot + 1;
        let network = boundary.with_input_stage(stage)?;
        DistributedExec::new(Arc::new(CoalescePartitionsExec::new(network))).execute(0, ctx)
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
        write!(f, "AssignedSnapshotExec: input={}", self.slot)
    }
}
impl ExecutionPlan for SnapshotExec {
    fn name(&self) -> &str {
        "AssignedSnapshotExec"
    }
    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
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
        if partition != 0 {
            return exec_err!("invalid SQL partition");
        }
        let Some(bound) = ctx.session_config().get_extension::<Bound>() else {
            return self.receive(ctx);
        };
        let Some((plan, failure)) = bound.plans.get(self.slot) else {
            return exec_err!("unassigned SQL input");
        };
        let input = execute_stream(plan.clone(), bound.context.clone());
        let Some(message_bytes) = bound.message_bytes else {
            return input;
        };
        let failure = failure.clone();
        let indexer = bound.indexer.clone();
        let limit = message_bytes - (message_bytes / 4).min(16 << 10);
        let batches = input
            .map_err(|e| worker_error(e, &failure, &indexer))?
            .map_ok(move |batch| {
                let mut pieces = Vec::new();
                flight_batches(batch, limit, &mut pieces)?;
                Ok(stream::iter(pieces.into_iter().map(Ok)))
            })
            .map(|batch| batch.flatten())
            .try_flatten()
            .map_err(move |e| worker_error(e, &failure, &indexer));
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            ExecutionPlan::schema(self),
            batches,
        )))
    }
}

const ASSIGNED: &[u8] = b"\x00owc:assigned:2";
#[derive(Debug)]
pub(super) struct Codec;
impl PhysicalExtensionCodec for Codec {
    fn try_encode(
        &self,
        node: Arc<dyn ExecutionPlan>,
        buf: &mut Vec<u8>,
        _: &dyn PhysicalProtoConverterExtension,
    ) -> Result<()> {
        let Some(input) = node.downcast_ref::<SnapshotExec>() else {
            return plan_err!("unassigned SQL operation");
        };
        buf.extend_from_slice(ASSIGNED);
        buf.push(input.slot as u8);
        Ok(())
    }
    fn try_decode(
        &self,
        buf: &[u8],
        inputs: &[Arc<dyn ExecutionPlan>],
        ctx: &TaskContext,
        _: &dyn PhysicalProtoConverterExtension,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        let Some((&slot, prefix)) = buf.split_last() else {
            return plan_err!("missing SQL input");
        };
        if prefix != ASSIGNED || !inputs.is_empty() {
            return plan_err!("unexpected SQL operation");
        }
        let Some(bound) = ctx.session_config().get_extension::<Bound>() else {
            return plan_err!("missing SQL snapshot");
        };
        let Some((plan, _)) = bound.plans.get(slot as usize) else {
            return plan_err!("unassigned SQL input");
        };
        Ok(Arc::new(SnapshotExec::new(plan.schema(), slot as usize)))
    }
}

pub fn task_bytes(slot: usize) -> Result<Vec<u8>> {
    let plan = SnapshotExec::new(
        Arc::new(datafusion::arrow::datatypes::Schema::empty()),
        slot,
    );
    use datafusion_distributed::MaybeEncoded;
    let config = datafusion::prelude::SessionConfig::new().with_distributed_user_codec(Codec);
    let ctx = Arc::new(TaskContext::default().with_session_config(config));
    MaybeEncoded::<Arc<dyn ExecutionPlan>>::Decoded(Arc::new(plan)).encode(&ctx)
}

#[derive(Clone)]
pub struct Cost {
    plan: Arc<dyn ExecutionPlan>,
    pool: Arc<dyn MemoryPool>,
    pub(super) failure: Arc<OnceLock<&'static str>>,
}
impl Cost {
    pub(crate) fn new(
        plan: Arc<dyn ExecutionPlan>,
        ctx: &datafusion::prelude::SessionContext,
    ) -> Self {
        Self {
            plan,
            pool: ctx.runtime_env().memory_pool.clone(),
            failure: Default::default(),
        }
    }
    pub fn failure(&self) -> Option<&'static str> {
        self.failure.get().copied()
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
