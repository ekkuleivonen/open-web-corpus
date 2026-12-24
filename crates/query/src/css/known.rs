use std::collections::BTreeSet;

use datafusion::logical_expr::{Distinct, Expr, JoinType, LogicalPlan};

use super::target::below;
use super::{Scopes, inputs, text};

pub(super) struct Known {
    pub selectors: BTreeSet<String>,
    pub all_used: bool,
}

impl Known {
    fn one(selector: Option<&str>) -> Known {
        Known {
            selectors: selector.map(str::to_owned).into_iter().collect(),
            all_used: true,
        }
    }

    fn all(parts: impl IntoIterator<Item = Option<Known>>) -> Option<Known> {
        let mut all = Known::one(None);
        for part in parts {
            let part = part?;
            all.selectors.extend(part.selectors);
            all.all_used &= part.all_used;
        }
        Some(all)
    }
}

pub(super) fn known(selector: &Expr, near: &[LogicalPlan], outer: Scopes) -> Option<Known> {
    let same = |expr: &Expr| known(expr, near, outer);
    let at = |plans: &[LogicalPlan], column| {
        plans.iter().find_map(|plan| {
            let at = plan.schema().maybe_index_of_column(column)?;
            Some(values(plan, at))
        })
    };
    match selector {
        Expr::Literal(value, _) if value.is_null() => Some(Known::one(None)),
        Expr::Alias(alias) => same(&alias.expr),
        Expr::Case(case) => {
            let otherwise = case.else_expr.as_deref();
            let then = case.when_then_expr.iter().map(|(_, then)| then.as_ref());
            Known::all(then.chain(otherwise).map(same))
        }
        Expr::Column(column) => at(near, column)?,
        Expr::OuterReferenceColumn(_, column) => {
            outer.iter().rev().find_map(|plans| at(plans, column))?
        }
        Expr::ScalarSubquery(subquery) => values(&subquery.subquery, 0),
        Expr::Cast(cast) if text(selector).is_none() => same(&cast.expr),
        written => Some(Known::one(Some(text(written)?))),
    }
}

fn values(plan: &LogicalPlan, at: usize) -> Option<Known> {
    let within = |expr: &Expr| known(expr, &inputs(plan), &[]);
    match plan {
        LogicalPlan::Values(values) => {
            Known::all(values.values.iter().map(|row| within(row.get(at)?)))
        }
        LogicalPlan::Projection(projection) => within(projection.expr.get(at)?),
        LogicalPlan::Aggregate(aggregate) => within(aggregate.group_expr.get(at)?),
        LogicalPlan::Distinct(Distinct::All(input)) => values(input, at),
        LogicalPlan::Union(union) => Known::all(union.inputs.iter().map(|input| values(input, at))),
        plan => {
            let (input, at) = below(plan, at)?;
            let mut known = values(plan.inputs()[input], at)?;
            known.all_used &= match plan {
                LogicalPlan::Join(join) => {
                    join.join_type == JoinType::Inner && join.on.is_empty() && join.filter.is_none()
                }
                LogicalPlan::Filter(_) | LogicalPlan::Limit(_) => false,
                _ => true,
            };
            Some(known)
        }
    }
}
