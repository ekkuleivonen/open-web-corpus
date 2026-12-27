use std::collections::BTreeSet;

use datafusion::arrow::datatypes::DataType;
use datafusion::logical_expr::{Distinct, Expr, LogicalPlan};

use super::target::below;
use super::{Scopes, inputs, text};

type Known = Option<BTreeSet<String>>;

pub(super) fn known(selector: &Expr, near: &[LogicalPlan], outer: Scopes) -> Known {
    let same = |expr: &Expr| known(expr, near, outer);
    let at = |plans: &[LogicalPlan], column| {
        plans.iter().find_map(|plan| {
            let at = plan.schema().maybe_index_of_column(column)?;
            Some(values(plan, at))
        })
    };
    match selector {
        Expr::Literal(value, _) if value.is_null() => Some(BTreeSet::new()),
        Expr::Literal(..) => Some(BTreeSet::from([text(selector)?.to_owned()])),
        Expr::Alias(alias) => same(&alias.expr),
        Expr::Cast(cast) if is_text(cast.field.data_type()) => same(&cast.expr),
        Expr::Case(case) => {
            let otherwise = case.else_expr.as_deref();
            let then = case.when_then_expr.iter().map(|(_, then)| then.as_ref());
            all(then.chain(otherwise).map(same))
        }
        Expr::Column(column) => at(near, column)?,
        Expr::OuterReferenceColumn(_, column) => {
            outer.iter().rev().find_map(|plans| at(plans, column))?
        }
        Expr::ScalarSubquery(subquery) => values(&subquery.subquery, 0),
        _ => None,
    }
}

fn is_text(data_type: &DataType) -> bool {
    matches!(
        data_type,
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View
    )
}

fn all(parts: impl Iterator<Item = Known>) -> Known {
    let parts = parts.collect::<Option<Vec<_>>>()?;
    Some(parts.into_iter().flatten().collect())
}

fn values(plan: &LogicalPlan, at: usize) -> Known {
    let within = |expr: &Expr| known(expr, &inputs(plan), &[]);
    match plan {
        LogicalPlan::Values(values) => all(values.values.iter().map(|row| within(row.get(at)?))),
        LogicalPlan::Projection(projection) => within(projection.expr.get(at)?),
        LogicalPlan::Aggregate(aggregate) => within(aggregate.group_expr.get(at)?),
        LogicalPlan::Distinct(Distinct::All(input)) => values(input, at),
        LogicalPlan::Union(union) => all(union.inputs.iter().map(|input| values(input, at))),
        plan => {
            let (input, at) = below(plan, at)?;
            values(plan.inputs()[input], at)
        }
    }
}
