mod page;

use std::sync::Arc;

use datafusion::arrow::datatypes::DataType;
use datafusion::catalog::TableProvider;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{Column, DFSchema, Result, ScalarValue, plan_err};
use datafusion::config::ConfigOptions;
use datafusion::datasource::{provider_as_source, source_as_provider};
use datafusion::logical_expr::{
    ColumnarValue, Expr, Join, JoinType, LogicalPlan, Projection, ScalarFunctionArgs, ScalarUDF,
    ScalarUDFImpl, Signature, SubqueryAlias, TableScan, Volatility, lit,
};
use datafusion::optimizer::AnalyzerRule;

pub(crate) use page::{NodeRows, Page, Selector};

use crate::dom::DomTable;

#[derive(Debug, PartialEq, Eq, Hash)]
struct Css {
    signature: Signature,
}

impl ScalarUDFImpl for Css {
    fn name(&self) -> &str {
        "css"
    }

    fn signature(&self) -> &Signature {
        &self.signature
    }

    fn return_type(&self, _arguments: &[DataType]) -> Result<DataType> {
        Ok(DataType::Boolean)
    }

    fn invoke_with_args(&self, _arguments: ScalarFunctionArgs) -> Result<ColumnarValue> {
        plan_err!("css cannot tell which node to test here")
    }
}

pub(crate) fn function() -> ScalarUDF {
    ScalarUDF::from(Css {
        signature: Signature::variadic_any(Volatility::Immutable),
    })
}

struct Call {
    node: Option<Expr>,
    selector: String,
}

fn is_call(expr: &Expr) -> bool {
    matches!(expr, Expr::ScalarFunction(function) if function.name() == "css")
}

impl Call {
    fn read(expr: &Expr) -> Result<Call> {
        let arguments = match expr {
            Expr::ScalarFunction(function) => function.args.as_slice(),
            _ => &[],
        };
        let (node, selector) = match arguments {
            [selector] => (None, selector),
            [node, selector] => (Some(node.clone()), selector),
            _ => {
                return plan_err!(
                    "css takes a selector, or a node_index and a selector, as in css(d.node_index, 'h2')"
                );
            }
        };
        let Some(selector) = text(selector) else {
            return plan_err!("the selector in css must be written out as text");
        };
        if let Err(error) = page::selector(selector) {
            return plan_err!("{error}");
        }
        Ok(Call {
            node,
            selector: selector.to_owned(),
        })
    }
}

fn text(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Literal(value, _) => value.try_as_str().flatten(),
        Expr::Cast(cast) => text(&cast.expr),
        _ => None,
    }
}

#[derive(Debug)]
pub(crate) struct CssRule;

impl AnalyzerRule for CssRule {
    fn name(&self) -> &str {
        "css"
    }

    fn analyze(&self, plan: LogicalPlan, _config: &ConfigOptions) -> Result<LogicalPlan> {
        let mut used = 0;
        Ok(plan
            .transform_up_with_subqueries(|node| answer(node, &mut used))?
            .data)
    }
}

fn answer(node: LogicalPlan, used: &mut usize) -> Result<Transformed<LogicalPlan>> {
    let mut calls = Vec::new();
    node.apply_expressions(|expr| {
        expr.apply(|expr| {
            if is_call(expr) && !calls.contains(expr) {
                calls.push(expr.clone());
            }
            Ok(TreeNodeRecursion::Continue)
        })
    })?;
    if calls.is_empty() || matches!(node, LogicalPlan::TableScan(_)) {
        return Ok(Transformed::no(node));
    }
    let mut inputs: Vec<LogicalPlan> = node.inputs().into_iter().cloned().collect();
    let mut answers = Vec::new();
    for expr in calls {
        let call = Call::read(&expr)?;
        let (input, read) = tested(&inputs, &call)?;
        let name = format!("__css_{used}");
        *used += 1;
        let (exposed, answer) = expose(&inputs[input], &read.path, &call.selector, &name)?;
        inputs[input] = exposed;
        answers.push((expr, Expr::Column(answer)));
    }
    replaced(node, inputs, &answers).map(Transformed::yes)
}

fn tested(inputs: &[LogicalPlan], call: &Call) -> Result<(usize, DomRead)> {
    let mut reads: Vec<(usize, DomRead)> = Vec::new();
    for (input, plan) in inputs.iter().enumerate() {
        let column = match &call.node {
            None => None,
            Some(node) => {
                let Expr::Column(column) = node else {
                    continue;
                };
                let Some(at) = plan.schema().maybe_index_of_column(column) else {
                    continue;
                };
                Some(at)
            }
        };
        reads.extend(
            dom_reads(plan)
                .into_iter()
                .filter(|read| column.is_none_or(|at| read.node_index.contains(&at)))
                .map(|read| (input, read)),
        );
    }
    let selector = &call.selector;
    match reads.len() {
        1 => Ok(reads.remove(0)),
        0 => plan_err!("css('{selector}') has no dom rows to test here"),
        _ => plan_err!(
            "css('{selector}') could test more than one dom; name one, as in css(d.node_index, '{selector}')"
        ),
    }
}

fn replaced(
    node: LogicalPlan,
    inputs: Vec<LogicalPlan>,
    answers: &[(Expr, Expr)],
) -> Result<LogicalPlan> {
    let names_columns = matches!(
        node,
        LogicalPlan::Projection(_) | LogicalPlan::Aggregate(_) | LogicalPlan::Window(_)
    );
    let exprs = node
        .expressions()
        .into_iter()
        .map(|expr| {
            let (relation, name) = expr.qualified_name();
            let expr = expr
                .transform_down(|expr| {
                    Ok(match answers.iter().find(|(call, _)| *call == expr) {
                        Some((_, answer)) => {
                            Transformed::new(answer.clone(), true, TreeNodeRecursion::Jump)
                        }
                        None => Transformed::no(expr),
                    })
                })?
                .data;
            Ok(
                if names_columns && expr.qualified_name() != (relation.clone(), name.clone()) {
                    expr.alias_qualified(relation, name)
                } else {
                    expr
                },
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let before = Arc::clone(node.schema());
    let after = node.with_new_exprs(exprs, inputs)?;
    if after.schema().fields().len() == before.fields().len() {
        return Ok(after);
    }
    Ok(LogicalPlan::Projection(Projection::try_new(
        columns(&before),
        Arc::new(after),
    )?))
}

fn columns(schema: &DFSchema) -> Vec<Expr> {
    schema
        .iter()
        .map(|field| Expr::Column(Column::from(field)))
        .collect()
}

struct DomRead {
    path: Vec<usize>,
    node_index: Vec<usize>,
}

fn is_dom(scan: &TableScan) -> bool {
    scan.table_name.table() == "dom"
        && scan
            .table_name
            .schema()
            .is_none_or(|schema| schema == "public")
}

fn keeps_rows(plan: &LogicalPlan) -> bool {
    matches!(
        plan,
        LogicalPlan::SubqueryAlias(_)
            | LogicalPlan::Filter(_)
            | LogicalPlan::Sort(_)
            | LogicalPlan::Limit(_)
            | LogicalPlan::Window(_)
    )
}

fn sides(join: &Join) -> &'static [usize] {
    match join.join_type {
        JoinType::Inner | JoinType::Left | JoinType::Right | JoinType::Full => &[0, 1],
        JoinType::LeftSemi | JoinType::LeftAnti | JoinType::LeftMark => &[0],
        JoinType::RightSemi | JoinType::RightAnti | JoinType::RightMark => &[1],
    }
}

fn dom_reads(plan: &LogicalPlan) -> Vec<DomRead> {
    let below = |input: usize, place: &dyn Fn(usize) -> Vec<usize>| {
        dom_reads(plan.inputs()[input])
            .into_iter()
            .map(|mut read| {
                read.path.insert(0, input);
                read.node_index = read.node_index.into_iter().flat_map(place).collect();
                read
            })
            .collect::<Vec<_>>()
    };
    match plan {
        LogicalPlan::TableScan(scan) if is_dom(scan) => vec![DomRead {
            path: Vec::new(),
            node_index: scan
                .projected_schema
                .index_of_column_by_name(None, "node_index")
                .into_iter()
                .collect(),
        }],
        LogicalPlan::Projection(projection) => below(0, &|at| {
            let from = Column::from(projection.input.schema().qualified_field(at));
            projection
                .expr
                .iter()
                .enumerate()
                .filter(|(_, expr)| matches!((*expr).clone().unalias(), Expr::Column(column) if column == from))
                .map(|(at, _)| at)
                .collect()
        }),
        LogicalPlan::Join(join) => {
            let sides = sides(join);
            let offset = |side: usize| match (side, sides.len()) {
                (1, 2) => join.left.schema().fields().len(),
                _ => 0,
            };
            sides
                .iter()
                .flat_map(|&side| below(side, &|at| vec![at + offset(side)]))
                .collect()
        }
        plan if keeps_rows(plan) => below(0, &|at| vec![at]),
        _ => Vec::new(),
    }
}

fn expose(
    plan: &LogicalPlan,
    path: &[usize],
    selector: &str,
    name: &str,
) -> Result<(LogicalPlan, Column)> {
    if let LogicalPlan::TableScan(scan) = plan {
        let answer = Column::new(Some(scan.table_name.clone()), name);
        return Ok((read_with(scan, selector, name)?, answer));
    }
    let Some((&input, path)) = path.split_first() else {
        return plan_err!("css lost the dom rows it tests");
    };
    let mut inputs: Vec<LogicalPlan> = plan.inputs().into_iter().cloned().collect();
    let (exposed, answer) = expose(&inputs[input], path, selector, name)?;
    match plan {
        LogicalPlan::SubqueryAlias(alias) => Ok((
            LogicalPlan::SubqueryAlias(SubqueryAlias::try_new(
                Arc::new(exposed),
                alias.alias.clone(),
            )?),
            Column::new(Some(alias.alias.clone()), name),
        )),
        LogicalPlan::Projection(projection) => {
            let mut exprs = projection.expr.clone();
            exprs.push(Expr::Column(answer.clone()));
            let plan = Projection::try_new(exprs, Arc::new(exposed))?;
            Ok((LogicalPlan::Projection(plan), answer))
        }
        _ => {
            inputs[input] = exposed;
            Ok((plan.with_new_exprs(plan.expressions(), inputs)?, answer))
        }
    }
}

fn read_with(scan: &TableScan, selector: &str, name: &str) -> Result<LogicalPlan> {
    let provider = source_as_provider(&scan.source)?;
    let Some(dom) = provider.downcast_ref::<DomTable>() else {
        let table = Some(scan.table_name.clone());
        let node = Expr::Column(Column::new(table.clone(), "node_index"));
        let mut exprs = columns(&scan.projected_schema);
        exprs.push(
            function()
                .call(vec![node, lit(ScalarValue::from(selector))])
                .alias_qualified(table, name),
        );
        let scan = Arc::new(LogicalPlan::TableScan(scan.clone()));
        return Ok(LogicalPlan::Projection(Projection::try_new(exprs, scan)?));
    };
    let dom = Arc::new(dom.with_selector(name, page::selector(selector).map_err(plan_error)?));
    let schema = dom.schema();
    let mut scan = scan.clone();
    let read = match &mut scan.projection {
        Some(projection) => {
            projection.push(schema.fields().len() - 1);
            schema.project(projection)?
        }
        None => schema.as_ref().clone(),
    };
    scan.projected_schema = Arc::new(DFSchema::try_from_qualified_schema(
        scan.table_name.clone(),
        &read,
    )?);
    scan.source = provider_as_source(dom);
    Ok(LogicalPlan::TableScan(scan))
}

fn plan_error(message: String) -> datafusion::error::DataFusionError {
    datafusion::error::DataFusionError::Plan(message)
}
