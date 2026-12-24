mod computed;
mod page;

use std::fmt;
use std::sync::Arc;

use datafusion::arrow::datatypes::DataType;
use datafusion::catalog::TableProvider;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{Column, DFSchema, DataFusionError, Result, ScalarValue, plan_err};
use datafusion::config::ConfigOptions;
use datafusion::datasource::{provider_as_source, source_as_provider};
use datafusion::logical_expr::utils::split_conjunction;
use datafusion::logical_expr::{
    ColumnarValue, Expr, Join, JoinType, LogicalPlan, LogicalPlanBuilder, Projection,
    ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Subquery, SubqueryAlias, TableScan,
    TableSource, Volatility, lit, when,
};
use datafusion::optimizer::AnalyzerRule;
use datafusion::prelude::col;

use computed::{Computed, Every, among, computed, selectors_by_node};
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
    selector: Expr,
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
        if let Some(selector) = text(selector)
            && let Err(error) = page::selector(selector)
        {
            return plan_err!("{error}");
        }
        Ok(Call {
            node,
            selector: selector.clone(),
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

pub(crate) struct CssRule {
    dom: Arc<dyn TableSource>,
}

impl CssRule {
    pub fn new(dom: Arc<dyn TableProvider>) -> CssRule {
        CssRule {
            dom: provider_as_source(dom),
        }
    }
}

impl fmt::Debug for CssRule {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("CssRule")
    }
}

impl AnalyzerRule for CssRule {
    fn name(&self) -> &str {
        "css"
    }

    fn analyze(&self, plan: LogicalPlan, _config: &ConfigOptions) -> Result<LogicalPlan> {
        let mut used = 0;
        Ok(plan
            .transform_up_with_subqueries(|node| self.answer(node, &mut used))?
            .data)
    }
}

impl CssRule {
    fn answer(&self, node: LogicalPlan, used: &mut usize) -> Result<Transformed<LogicalPlan>> {
        if matches!(node, LogicalPlan::TableScan(_)) {
            return Ok(Transformed::no(node));
        }
        let sources: Vec<LogicalPlan> = node.inputs().into_iter().cloned().collect();
        let node = node.map_subqueries(|plan| {
            plan.transform_up_with_subqueries(|plan| {
                self.answer_computed(plan, &sources, true, used)
            })
        })?;
        let node = node.transform_data(|node| self.answer_computed(node, &sources, false, used))?;
        node.transform_data(|node| self.answer_written(node, used))
    }

    fn answer_written(
        &self,
        node: LogicalPlan,
        used: &mut usize,
    ) -> Result<Transformed<LogicalPlan>> {
        let before: Vec<LogicalPlan> = node.inputs().into_iter().cloned().collect();
        let calls = calls(&node, &before)?;
        if calls.is_empty() {
            return Ok(Transformed::no(node));
        }
        let mut inputs = before.clone();
        let mut answers = Vec::new();
        let mut elsewhere = Vec::new();
        for expr in calls {
            let call = Call::read(&from_inside(expr.clone())?)?;
            let Some(selector) = text(&call.selector) else {
                continue;
            };
            let Some((input, read)) = tested(&inputs, &call)? else {
                elsewhere.push((expr, call));
                continue;
            };
            let (exposed, answer) = expose(&inputs[input], &read.path, selector, &next_name(used))?;
            inputs[input] = exposed;
            answers.push((expr, Expr::Column(answer)));
        }
        for (expr, call) in elsewhere {
            let named = named(&before, &call)?;
            let name = next_name(used);
            let selector = text(&call.selector).unwrap_or_default();
            let matched = matched_nodes(&self.dom, selector, &name)?;
            let input = &mut inputs[named.input];
            *input = named.join(input, matched, &name, JoinType::Left)?;
            let found = Expr::Column(Column::new(Some(name), "__css_capture"));
            answers.push((expr, named.when_known(found.is_not_null())?));
        }
        for (expr, answer) in &mut answers {
            if is_from_outside(expr) {
                *answer = from_outside(answer.clone(), &inputs)?;
            }
        }
        if answers.is_empty() {
            return Ok(Transformed::no(node));
        }
        replaced(node, inputs, &answers).map(Transformed::yes)
    }

    fn answer_computed(
        &self,
        node: LogicalPlan,
        sources: &[LogicalPlan],
        outside: bool,
        used: &mut usize,
    ) -> Result<Transformed<LogicalPlan>> {
        let mut calls: Vec<(Expr, Vec<LogicalPlan>)> = Vec::new();
        each_call(&node, &mut |expr, call| {
            let selector = from_inside(call.selector.clone())?;
            if !call.node.as_ref().is_some_and(is_from_outside)
                && is_from_outside(&call.selector) == outside
                && sources_have(sources, &selector)
            {
                calls.push((expr.clone(), sources.to_vec()));
            }
            Ok(())
        })?;
        node.apply_subqueries(|plan| {
            plan.apply_with_subqueries(|plan| {
                each_call(plan, &mut |expr, call| {
                    let within: Vec<LogicalPlan> = plan.inputs().into_iter().cloned().collect();
                    if let Some(node) = &call.node
                        && is_from_outside(node)
                        && sources_have(sources, &from_inside(node.clone())?)
                        && !is_from_outside(&call.selector)
                        && sources_have(&within, &call.selector)
                    {
                        calls.push((expr.clone(), within));
                    }
                    Ok(())
                })?;
                Ok(TreeNodeRecursion::Continue)
            })
        })?;
        if calls.is_empty() {
            return Ok(Transformed::no(node));
        }
        let before: Vec<LogicalPlan> = node.inputs().into_iter().cloned().collect();
        let mut inputs = before.clone();
        let mut answers = Vec::new();
        for (expr, sources) in calls {
            let call = Call::read(&expr)?;
            let named = named(&before, &Call::read(&from_inside(expr.clone())?)?)?;
            let selector = from_inside(call.selector.clone())?;
            let name = next_name(used);
            let Computed { every, matched } = computed(&self.dom, &sources, &selector, &name)?;
            let input = &mut inputs[named.input];
            let stays_the_same = matches!(every, Every::Known(_));
            if (stays_the_same || outside) && required(&node, &expr) {
                *input = named.join(input, matched, &name, JoinType::Inner)?;
                let found = Expr::Column(Column::new(Some(name), "__css_selector"));
                answers.push((expr, found.eq(call.selector)));
                continue;
            }
            let listed = format!("{name}_all");
            let selectors = selectors_by_node(matched, &listed)?;
            *input = named.join(input, selectors, &listed, JoinType::Left)?;
            let selectors = Expr::Column(Column::new(Some(listed), "__css_selectors"));
            let every = match every {
                Every::Known(every) => every,
                Every::Asked(every) => {
                    let name = format!("{name}_every");
                    let every = LogicalPlanBuilder::from(every).alias(name.as_str())?;
                    *input = LogicalPlanBuilder::from(input.clone())
                        .cross_join(every.build()?)?
                        .build()?;
                    Expr::Column(Column::new(Some(name), "__css_every"))
                }
            };
            let place = |expr| match &call.node {
                Some(node) if is_from_outside(node) => from_outside(expr, &inputs),
                _ => Ok(expr),
            };
            let named = Named {
                input: named.input,
                capture: place(named.capture)?,
                node: place(named.node)?,
            };
            let found = among(place(every)?, place(selectors)?, call.selector.clone());
            answers.push((expr, named.when_known(found)?));
        }
        replaced(node, inputs, &answers).map(Transformed::yes)
    }
}

fn each_call(
    plan: &LogicalPlan,
    computed: &mut dyn FnMut(&Expr, &Call) -> Result<()>,
) -> Result<()> {
    let mut seen: Vec<Expr> = Vec::new();
    plan.apply_expressions(|expr| {
        expr.apply(|expr| {
            if is_call(expr) && !seen.contains(expr) {
                let call = Call::read(expr)?;
                if text(&call.selector).is_none() {
                    computed(expr, &call)?;
                }
                seen.push(expr.clone());
            }
            Ok(TreeNodeRecursion::Continue)
        })
    })?;
    Ok(())
}

fn next_name(used: &mut usize) -> String {
    *used += 1;
    format!("__css_{used}")
}

fn sources_have(sources: &[LogicalPlan], expr: &Expr) -> bool {
    let mut columns = expr.column_refs().into_iter();
    columns.all(|column| sources.iter().any(|one| one.schema().has_column(column)))
}

fn required(node: &LogicalPlan, call: &Expr) -> bool {
    matches!(node, LogicalPlan::Filter(filter) if split_conjunction(&filter.predicate).contains(&call))
}

fn matched_nodes(dom: &Arc<dyn TableSource>, selector: &str, name: &str) -> Result<LogicalPlan> {
    let dom = LogicalPlanBuilder::scan("dom", Arc::clone(dom), None)?.build()?;
    let (dom, matches) = expose(&dom, &[], selector, name)?;
    LogicalPlanBuilder::from(dom)
        .filter(Expr::Column(matches))?
        .project([
            col("dom.capture_id").alias("__css_capture"),
            col("dom.node_index").alias("__css_node"),
        ])?
        .alias(name)?
        .build()
}

fn calls(node: &LogicalPlan, inputs: &[LogicalPlan]) -> Result<Vec<Expr>> {
    let mut calls = Vec::new();
    node.apply_expressions(|expr| {
        expr.apply(|expr| {
            if is_call(expr) && !is_from_outside(expr) && !calls.contains(expr) {
                calls.push(expr.clone());
            }
            Ok(TreeNodeRecursion::Continue)
        })
    })?;
    node.apply_subqueries(|plan| {
        plan.apply_with_subqueries(|plan| {
            plan.apply_expressions(|expr| {
                expr.apply(|expr| {
                    if is_call(expr) && is_from_outside(expr) && !calls.contains(expr) {
                        let inside = from_inside(expr.clone())?;
                        if inputs.iter().any(|input| has_columns(input, &inside)) {
                            calls.push(expr.clone());
                        }
                    }
                    Ok(TreeNodeRecursion::Continue)
                })
            })
        })
    })?;
    Ok(calls)
}

fn has_columns(plan: &LogicalPlan, expr: &Expr) -> bool {
    let mut columns = expr.column_refs().into_iter();
    columns.all(|column| plan.schema().has_column(column))
}

fn is_from_outside(expr: &Expr) -> bool {
    expr.exists(|expr| Ok(matches!(expr, Expr::OuterReferenceColumn(..))))
        .unwrap_or(true)
}

fn from_inside(expr: Expr) -> Result<Expr> {
    let expr = expr.transform(|expr| {
        Ok(match expr {
            Expr::OuterReferenceColumn(_, column) => Transformed::yes(Expr::Column(column)),
            expr => Transformed::no(expr),
        })
    })?;
    Ok(expr.data)
}

fn from_outside(expr: Expr, inputs: &[LogicalPlan]) -> Result<Expr> {
    let mut schema = DFSchema::empty();
    for input in inputs {
        schema.merge(input.schema());
    }
    let expr = expr.transform(|expr| {
        Ok(match expr {
            Expr::Column(column) => {
                let (_, field) = schema.qualified_field_from_column(&column)?;
                Transformed::yes(Expr::OuterReferenceColumn(Arc::clone(field), column))
            }
            expr => Transformed::no(expr),
        })
    })?;
    Ok(expr.data)
}

fn tested(inputs: &[LogicalPlan], call: &Call) -> Result<Option<(usize, DomRead)>> {
    let mut reads: Vec<(usize, DomRead)> = Vec::new();
    for (input, plan) in inputs.iter().enumerate() {
        let column = match &call.node {
            None => None,
            Some(Expr::Column(column)) => {
                let Some(at) = plan.schema().maybe_index_of_column(column) else {
                    continue;
                };
                Some(at)
            }
            Some(_) => continue,
        };
        reads.extend(
            dom_reads(plan)
                .into_iter()
                .filter(|read| column.is_none_or(|at| read.node_index.contains(&at)))
                .map(|read| (input, read)),
        );
    }
    if reads.len() > 1 {
        return Err(unclear(call));
    }
    Ok(reads.pop())
}

struct Named {
    input: usize,
    capture: Expr,
    node: Expr,
}

impl Named {
    fn join(
        &self,
        input: &LogicalPlan,
        matched: LogicalPlan,
        name: &str,
        join: JoinType,
    ) -> Result<LogicalPlan> {
        let found = |column: &str| Expr::Column(Column::new(Some(name), column));
        let keys = (
            vec![self.capture.clone(), self.node.clone()],
            vec![found("__css_capture"), found("__css_node")],
        );
        LogicalPlanBuilder::from(input.clone())
            .join_with_expr_keys(matched, join, keys, None)?
            .build()
    }

    fn when_known(self, answer: Expr) -> Result<Expr> {
        when(
            self.capture.is_not_null().and(self.node.is_not_null()),
            answer,
        )
        .end()
    }
}

fn named(inputs: &[LogicalPlan], call: &Call) -> Result<Named> {
    let (relation, node) = match &call.node {
        Some(node) => {
            let relation = node.column_refs().into_iter().next();
            (
                relation.and_then(|column| column.relation.clone()),
                node.clone(),
            )
        }
        None => {
            let mut nodes: Vec<Column> = match tested(inputs, call)? {
                Some((input, read)) => read
                    .node_index
                    .iter()
                    .map(|&at| Column::from(inputs[input].schema().qualified_field(at)))
                    .collect(),
                None => inputs
                    .iter()
                    .flat_map(|input| input.schema().columns())
                    .filter(|column| column.name == "node_index")
                    .collect(),
            };
            if nodes.len() > 1 {
                return Err(unclear(call));
            }
            let Some(node) = nodes.pop() else {
                return Err(nameless(call));
            };
            (node.relation.clone(), Expr::Column(node))
        }
    };
    let capture = Expr::Column(Column::new(relation, "capture_id"));
    let input = inputs
        .iter()
        .position(|input| has_columns(input, &node) && has_columns(input, &capture))
        .ok_or_else(|| nameless(call))?;
    Ok(Named {
        input,
        capture,
        node,
    })
}

impl fmt::Display for Call {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match text(&self.selector) {
            Some(selector) => write!(f, "'{selector}'"),
            None => write!(f, "{}", self.selector),
        }
    }
}

fn unclear(call: &Call) -> DataFusionError {
    DataFusionError::Plan(format!(
        "css({call}) could test more than one node; name one, as in css(d.node_index, {call})"
    ))
}

fn nameless(call: &Call) -> DataFusionError {
    DataFusionError::Plan(format!(
        "css({call}) needs the capture_id and node_index of the node it tests, and these rows do not have both"
    ))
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
            let expr = answered(expr, answers)?;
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

fn answered(expr: Expr, answers: &[(Expr, Expr)]) -> Result<Expr> {
    let inside = |mut subquery: Subquery| -> Result<Subquery> {
        let plan = Arc::unwrap_or_clone(subquery.subquery)
            .transform_up_with_subqueries(|plan| {
                plan.map_expressions(|expr| answered(expr, answers).map(Transformed::yes))
            })?
            .data;
        subquery.outer_ref_columns = plan.all_out_ref_exprs();
        subquery.subquery = Arc::new(plan);
        Ok(subquery)
    };
    let expr = expr.transform_down(|expr| {
        if let Some((_, answer)) = answers.iter().find(|(call, _)| *call == expr) {
            let answer = answer.clone();
            return Ok(Transformed::new(answer, true, TreeNodeRecursion::Jump));
        }
        if !answers.iter().any(|(call, _)| is_from_outside(call)) {
            return Ok(Transformed::no(expr));
        }
        Ok(match expr {
            Expr::Exists(mut exists) => {
                exists.subquery = inside(exists.subquery)?;
                Transformed::yes(Expr::Exists(exists))
            }
            Expr::InSubquery(mut among) => {
                among.subquery = inside(among.subquery)?;
                Transformed::yes(Expr::InSubquery(among))
            }
            Expr::ScalarSubquery(subquery) => {
                Transformed::yes(Expr::ScalarSubquery(inside(subquery)?))
            }
            expr => Transformed::no(expr),
        })
    })?;
    Ok(expr.data)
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
    let dom = Arc::new(dom.with_selector(
        name,
        page::selector(selector).map_err(DataFusionError::Plan)?,
    ));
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
