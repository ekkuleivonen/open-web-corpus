use std::collections::{BTreeMap, BTreeSet};

use datafusion::common::tree_node::{Transformed, TreeNode};
use datafusion::common::{Result, TableReference, plan_err};
use datafusion::datasource::provider_as_source;
use datafusion::functions_aggregate::expr_fn::count;
use datafusion::logical_expr::{Expr, JoinType, LogicalPlan, LogicalPlanBuilder};
use datafusion::prelude::{SessionContext, lit};
use datafusion_proto::logical_plan::{AsLogicalPlan, DefaultLogicalExtensionCodec};
use datafusion_proto::protobuf::{
    LogicalExprNode, LogicalPlanNode, logical_expr_node::ExprType,
    logical_plan_node::LogicalPlanType,
};
use datafusion_proto_common::protobuf_common::scalar_value::Value;
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::empty_tables;

#[derive(Clone, Serialize, Deserialize)]
pub struct Fragment {
    plan: Vec<u8>,
    count: bool,
}

fn like(value: Option<&LogicalExprNode>, pattern: Option<&LogicalExprNode>, escape: &str) -> bool {
    let Some(ExprType::Column(_)) = value.and_then(|v| v.expr_type.as_ref()) else {
        return false;
    };
    let Some(ExprType::Literal(literal)) = pattern.and_then(|p| p.expr_type.as_ref()) else {
        return false;
    };
    matches!(&literal.value,
        Some(Value::Utf8Value(s) | Value::Utf8ViewValue(s) | Value::LargeUtf8Value(s)) if s.len() <= 4096)
        && escape.chars().count() <= 1
}

fn expression(node: &LogicalExprNode, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    let child = |e| expression(e, depth + 1);
    match &node.expr_type {
        Some(ExprType::Column(_)) => true,
        Some(ExprType::Literal(v)) => matches!(
            v.value,
            Some(
                Value::Utf8Value(_)
                    | Value::Utf8ViewValue(_)
                    | Value::LargeUtf8Value(_)
                    | Value::BoolValue(_)
                    | Value::Int64Value(_)
                    | Value::Int32Value(_)
            )
        ),
        Some(ExprType::BinaryExpr(b)) => {
            (2..=8).contains(&b.operands.len())
                && matches!(
                    b.op.as_str(),
                    "Eq" | "NotEq" | "Lt" | "Gt" | "LtEq" | "GtEq" | "And" | "Or"
                )
                && b.operands.iter().all(child)
        }
        Some(ExprType::Like(e)) => like(e.expr.as_deref(), e.pattern.as_deref(), &e.escape_char),
        Some(ExprType::Ilike(e)) => like(e.expr.as_deref(), e.pattern.as_deref(), &e.escape_char),
        Some(ExprType::IsNullExpr(e)) => e.expr.as_deref().is_some_and(child),
        Some(ExprType::IsNotNullExpr(e)) => e.expr.as_deref().is_some_and(child),
        Some(ExprType::NotExpr(e)) => e.expr.as_deref().is_some_and(child),
        _ => false,
    }
}

fn capture_key(keys: &[LogicalExprNode]) -> bool {
    matches!(keys, [key] if matches!(&key.expr_type, Some(ExprType::Column(c)) if c.name == "capture_id"))
}

fn check(node: &LogicalPlanNode, depth: usize, tables: &mut BTreeSet<String>) -> Result<()> {
    use LogicalPlanType::*;
    if depth > 14 {
        return plan_err!("remote SQL fragment too deep");
    }
    let input = match &node.logical_plan_type {
        Some(EmptyTableScan(s)) if s.filters.is_empty() => {
            if let Some(name) = &s.table_name
                && let Ok(name) = TableReference::try_from(name.clone())
                && name.catalog().is_none_or(|c| c == "datafusion")
                && name.schema().is_none_or(|s| s == "public")
                && let Some((_, table)) =
                    empty_tables().into_iter().find(|(n, _)| *n == name.table())
                && s.schema == Some(table.schema().as_ref().try_into()?)
                && s.projection
                    .as_ref()
                    .is_none_or(|p| p.columns.len() <= table.schema().fields().len())
                && tables.insert(name.table().to_owned())
            {
                return Ok(());
            }
            return plan_err!("unrecognised or repeated remote SQL table");
        }
        Some(Projection(p))
            if p.expr.len() <= 64
                && p.expr
                    .iter()
                    .all(|e| matches!(e.expr_type, Some(ExprType::Column(_)))) =>
        {
            &p.input
        }
        Some(Selection(s)) if s.expr.as_deref().is_some_and(|e| expression(e, 0)) => &s.input,
        Some(SubqueryAlias(a)) => &a.input,
        Some(Sort(s))
            if depth == 0
                && (1..=100_000).contains(&s.fetch)
                && s.expr.len() <= 16
                && s.expr.iter().all(|e| {
                    e.expr
                        .as_ref()
                        .is_some_and(|x| matches!(x.expr_type, Some(ExprType::Column(_))))
                }) =>
        {
            &s.input
        }
        Some(Join(j))
            if matches!(
                j.join_type(),
                datafusion_proto_common::protobuf_common::JoinType::Inner
                    | datafusion_proto_common::protobuf_common::JoinType::Leftsemi
                    | datafusion_proto_common::protobuf_common::JoinType::Rightsemi
            ) && capture_key(&j.left_join_key)
                && capture_key(&j.right_join_key)
                && j.filter.is_none()
                && !j.null_aware =>
        {
            let Some(left) = &j.left else {
                return plan_err!("missing join input");
            };
            check(left, depth + 1, tables)?;
            &j.right
        }
        _ => {
            return plan_err!("unsupported remote SQL operation");
        }
    };
    let Some(child) = input else {
        return plan_err!("missing SQL input");
    };
    check(child, depth + 1, tables)
}

impl Fragment {
    pub(super) fn new(plan: &LogicalPlan, count: bool) -> Result<Self> {
        let proto = LogicalPlanNode::try_from_logical_plan(plan, &DefaultLogicalExtensionCodec {})?;
        check(&proto, 0, &mut BTreeSet::new())?;
        Ok(Self {
            plan: proto.encode_to_vec(),
            count,
        })
    }

    pub fn pattern(&self) -> &'static str {
        if self.count { "count" } else { "rows" }
    }

    pub(super) async fn bind(&self, context: &SessionContext) -> Result<LogicalPlan> {
        let proto = LogicalPlanNode::try_decode(&self.plan)?;
        let mut tables = BTreeSet::new();
        check(&proto, 0, &mut tables)?;
        let plan =
            proto.try_into_logical_plan(&context.task_ctx(), &DefaultLogicalExtensionCodec {})?;
        let mut sources = BTreeMap::new();
        for table in tables {
            let provider = context.table_provider(table.as_str()).await?;
            sources.insert(table, provider_as_source(provider));
        }
        let plan = plan
            .transform_up(|node| {
                if let LogicalPlan::TableScan(mut scan) = node {
                    let Some(source) = sources.remove(scan.table_name.table()) else {
                        return plan_err!("unassigned SQL table");
                    };
                    scan.source = source;
                    Ok(Transformed::yes(LogicalPlan::TableScan(scan)))
                } else {
                    Ok(Transformed::no(node))
                }
            })?
            .data;
        if !sources.is_empty() || !can_ship(&plan) {
            return plan_err!("unverified SQL alignment");
        }
        if self.count {
            LogicalPlanBuilder::from(plan)
                .aggregate(
                    Vec::<Expr>::new(),
                    [count(lit(1i64)).alias("partial_count")],
                )?
                .build()
        } else {
            Ok(plan)
        }
    }
}

#[derive(PartialEq)]
enum Key {
    Capture,
    Crawl,
    Site,
}

fn locality(plan: &LogicalPlan) -> Option<Key> {
    match plan {
        LogicalPlan::TableScan(s) if s.skip.unwrap_or_default() == 0 && s.filters.is_empty() => {
            let name = s.table_name.table();
            if name == "crawls" {
                Some(Key::Crawl)
            } else {
                empty_tables()
                    .iter()
                    .any(|(n, _)| *n == name)
                    .then_some(Key::Capture)
            }
        }
        LogicalPlan::Join(j)
            if matches!(
                j.join_type,
                JoinType::Inner | JoinType::LeftSemi | JoinType::RightSemi
            ) && j.filter.is_none() =>
        {
            let [(Expr::Column(a), Expr::Column(b))] = j.on.as_slice() else {
                return None;
            };
            if a.name != b.name {
                return None;
            }
            let left = locality(&j.left)?;
            let right = locality(&j.right)?;
            match a.name.as_str() {
                "capture_id" if left == Key::Capture && right == Key::Capture => Some(Key::Capture),
                "capture_id" if left != Key::Crawl && right != Key::Crawl => Some(Key::Site),
                "crawl" if left == Key::Crawl || right == Key::Crawl => Some(Key::Site),
                _ => None,
            }
        }
        LogicalPlan::Filter(f) => locality(&f.input),
        LogicalPlan::SubqueryAlias(a) => locality(&a.input),
        LogicalPlan::Projection(p) if p.expr.iter().all(|e| matches!(e, Expr::Column(_))) => {
            locality(&p.input)
        }
        _ => None,
    }
}

pub(super) fn aligned(plan: &LogicalPlan) -> bool {
    locality(plan) == Some(Key::Capture)
}

pub(super) fn same_site(plan: &LogicalPlan) -> bool {
    locality(plan).is_some()
}

pub(super) fn can_ship(plan: &LogicalPlan) -> bool {
    if let LogicalPlan::Sort(s) = plan {
        s.fetch.is_some()
            && s.expr.iter().all(|e| matches!(e.expr, Expr::Column(_)))
            && aligned(&s.input)
    } else {
        aligned(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion_proto::protobuf::{ListingTableScanNode, ProjectionNode};

    #[tokio::test]
    async fn a_projection_cannot_hide_a_file_or_network_scan_from_the_holder() {
        let scan = LogicalPlanNode {
            logical_plan_type: Some(LogicalPlanType::ListingScan(ListingTableScanNode {
                paths: vec![
                    "file:///unassigned".into(),
                    "https://unassigned.invalid/".into(),
                ],
                ..Default::default()
            })),
        };
        let plan = LogicalPlanNode {
            logical_plan_type: Some(LogicalPlanType::Projection(Box::new(ProjectionNode {
                input: Some(Box::new(scan)),
                ..Default::default()
            }))),
        };
        let fragment = Fragment {
            plan: plan.encode_to_vec(),
            count: false,
        };
        let error = fragment.bind(&SessionContext::new()).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported remote SQL operation")
        );
    }
}
