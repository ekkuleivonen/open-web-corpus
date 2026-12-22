use std::sync::Arc;

use datafusion::arrow::compute::SortOptions;
use datafusion::common::config::ConfigOptions;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{JoinType, Result};
use datafusion::physical_optimizer::PhysicalOptimizerRule;
use datafusion::physical_plan::ExecutionPlan;
use datafusion::physical_plan::joins::{HashJoinExec, SortMergeJoinExec};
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
