use std::sync::Arc;

use datafusion::arrow::compute::SortOptions;
use datafusion::common::config::ConfigOptions;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{JoinType, Result};
use datafusion::physical_optimizer::PhysicalOptimizerRule;
use datafusion::physical_plan::execution_plan::ChildrenPropertiesMode;
use datafusion::physical_plan::joins::{
    CrossJoinExec, HashJoinExec, NestedLoopJoinExec, SortMergeJoinExec,
};
use datafusion::physical_plan::sorts::sort::SortExec;
use datafusion::physical_plan::statistics::{StatisticsArgs, StatisticsContext};
use datafusion::physical_plan::{ExecutionPlan, ExecutionPlanProperties, ReplaceChildrenOptions};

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

#[derive(Debug)]
pub(crate) struct SortForStackedJoins(pub Arc<dyn PhysicalOptimizerRule + Send + Sync>);

impl PhysicalOptimizerRule for SortForStackedJoins {
    fn optimize(
        &self,
        plan: Arc<dyn ExecutionPlan>,
        config: &ConfigOptions,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        let plan = self.0.optimize(plan, config)?;
        let sorted = plan.transform_up(|node| {
            if node.downcast_ref::<SortMergeJoinExec>().is_none() {
                return Ok(Transformed::no(node));
            }
            let mut unsorted = false;
            let needed = node.required_input_ordering().into_iter();
            let inputs = node
                .children()
                .into_iter()
                .zip(needed)
                .map(|(input, needed)| {
                    let Some(needed) = needed.map(|needed| needed.into_single()) else {
                        return Ok(Arc::clone(input));
                    };
                    let order = input.equivalence_properties();
                    if order.ordering_satisfy_requirement(needed.clone())? {
                        return Ok(Arc::clone(input));
                    }
                    unsorted = true;
                    let sort = SortExec::new(needed.into(), Arc::clone(input));
                    Ok(Arc::new(sort.with_preserve_partitioning(true)) as _)
                });
            let inputs = inputs.collect::<Result<Vec<_>>>()?;
            match unsorted {
                true => node
                    .replace_children(
                        inputs,
                        ReplaceChildrenOptions::new(ChildrenPropertiesMode::Recompute),
                    )
                    .map(Transformed::yes),
                false => Ok(Transformed::no(node)),
            }
        })?;
        Ok(sorted.data)
    }

    fn name(&self) -> &str {
        self.0.name()
    }

    fn schema_check(&self) -> bool {
        self.0.schema_check()
    }
}

#[cfg(test)]
mod tests {
    use crate::{QueryLimits, Value, ask_snapshot};
    use owc_store::Readers;
    use tokio::time::Instant;

    #[tokio::test]
    async fn stacked_outer_joins_over_limited_groups_can_be_planned() {
        let limits = QueryLimits::of_this_machine().unwrap();
        let sql = "SELECT count(*), count(a.n), count(b.n) FROM (
                SELECT l.capture_id, max(r.node_index) AS node_index
                FROM dom l JOIN dom r ON r.node_index = l.node_index
                GROUP BY l.capture_id ORDER BY capture_id, node_index LIMIT 60
            ) x
            LEFT JOIN (SELECT capture_id AS c, node_index AS n FROM dom) a
                ON a.c = x.capture_id AND a.n = x.node_index
            LEFT JOIN (SELECT capture_id AS c, node_index AS n FROM dom) b
                ON b.c = x.capture_id AND b.n = x.node_index";
        let deadline = Instant::now() + limits.time;
        ask_snapshot(vec![], sql, limits, deadline, Readers::new().enter())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn null_aware_not_in_keeps_sql_semantics_under_tight_memory() {
        let limits = QueryLimits {
            memory: 4 << 20,
            ..QueryLimits::of_this_machine().unwrap()
        };
        let sql = "SELECT x FROM generate_series(1, 100000) AS a(x) WHERE x NOT IN (SELECT y FROM (VALUES (1), (NULL)) AS b(y))";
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
