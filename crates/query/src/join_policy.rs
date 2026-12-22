use std::sync::Arc;

use datafusion::arrow::compute::SortOptions;
use datafusion::common::config::ConfigOptions;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{JoinType, Result};
use datafusion::physical_optimizer::PhysicalOptimizerRule;
use datafusion::physical_plan::ExecutionPlan;
use datafusion::physical_plan::joins::{
    CrossJoinExec, HashJoinExec, NestedLoopJoinExec, SortMergeJoinExec,
};
use datafusion::physical_plan::statistics::{StatisticsArgs, StatisticsContext};

#[derive(Debug)]
pub(crate) struct SpillLargeHashJoins {
    max_build_bytes: usize,
}

impl SpillLargeHashJoins {
    pub(crate) fn new(max_build_bytes: usize) -> Self {
        Self { max_build_bytes }
    }
}

fn estimated_bytes(plan: &Arc<dyn ExecutionPlan>, stats_ctx: &StatisticsContext) -> Option<usize> {
    if let Ok(stats) = stats_ctx.compute(plan.as_ref(), &StatisticsArgs::default())
        && let Some(&bytes) = stats.total_byte_size.get_value()
    {
        return Some(bytes);
    }
    let mut sum = 0usize;
    let mut found = false;
    let _ = plan.apply(|node| {
        if node.downcast_ref::<HashJoinExec>().is_some()
            || node.downcast_ref::<SortMergeJoinExec>().is_some()
            || node.downcast_ref::<NestedLoopJoinExec>().is_some()
            || node.downcast_ref::<CrossJoinExec>().is_some()
        {
            found = false;
            return Ok(TreeNodeRecursion::Stop);
        }
        if node.children().is_empty() {
            if let Ok(stats) = stats_ctx.compute(node.as_ref(), &StatisticsArgs::default())
                && let Some(&bytes) = stats.total_byte_size.get_value()
            {
                sum = sum.saturating_add(bytes);
                found = true;
            } else {
                found = false;
                return Ok(TreeNodeRecursion::Stop);
            }
        }
        Ok(TreeNodeRecursion::Continue)
    });
    found.then_some(sum)
}

impl PhysicalOptimizerRule for SpillLargeHashJoins {
    fn optimize(
        &self,
        plan: Arc<dyn ExecutionPlan>,
        config: &ConfigOptions,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        if config.execution.target_partitions <= 1 || !config.optimizer.repartition_joins {
            return Ok(plan);
        }
        let stats_ctx = StatisticsContext::default();
        plan.transform_up(|node| {
            let Some(join) = node.downcast_ref::<HashJoinExec>() else {
                return Ok(Transformed::no(node));
            };
            if join.contains_projection()
                || join.null_aware
                || matches!(join.join_type(), JoinType::LeftMark | JoinType::RightMark)
            {
                return Ok(Transformed::no(node));
            }
            let fits =
                estimated_bytes(join.left(), &stats_ctx).is_some_and(|b| b <= self.max_build_bytes);
            if fits {
                return Ok(Transformed::no(node));
            }
            let sort_options = vec![SortOptions::default(); join.on().len()];
            match SortMergeJoinExec::try_new(
                Arc::clone(join.left()),
                Arc::clone(join.right()),
                join.on().to_vec(),
                join.filter().cloned(),
                *join.join_type(),
                sort_options,
                join.null_equality(),
            ) {
                Ok(smj) => Ok(Transformed::yes(Arc::new(smj))),
                Err(_) => Ok(Transformed::no(node)),
            }
        })
        .map(|transformed| transformed.data)
    }

    fn name(&self) -> &str {
        "owc_spill_large_hash_joins"
    }

    fn schema_check(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::{QueryLimits, Value, ask_snapshot};
    use owc_store::Readers;
    use tokio::time::Instant;

    #[tokio::test]
    async fn null_aware_not_in_keeps_sql_semantics_under_tight_memory() {
        let limits = QueryLimits {
            memory: 1 << 20,
            ..QueryLimits::of_this_machine().unwrap()
        };
        let sql = "SELECT x FROM (VALUES (1), (2), (NULL)) AS a(x) WHERE x NOT IN (SELECT y FROM (VALUES (1), (NULL)) AS b(y))";
        let mut answer = ask_snapshot(
            vec![],
            sql,
            limits,
            Instant::now() + limits.time,
            Readers::new().enter(),
        )
        .await
        .unwrap();
        let mut rows: Vec<Vec<Value>> = Vec::new();
        while let Some(batch) = answer.next_rows().await {
            rows.extend(batch.unwrap());
        }
        assert!(rows.is_empty(), "{rows:?}");
    }
}
