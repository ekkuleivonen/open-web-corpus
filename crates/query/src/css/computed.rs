use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};
use std::mem::size_of;
use std::sync::Arc;

use datafusion::arrow::array::{
    Array, ArrayRef, AsArray, BooleanArray, ListArray, ListBuilder, StringBuilder,
};
use datafusion::arrow::datatypes::{DataType, Field, FieldRef};
use datafusion::common::tree_node::{Transformed, TreeNode};
use datafusion::common::{Column, DataFusionError, Result, plan_err};
use datafusion::execution::memory_pool::{MemoryConsumer, MemoryPool, MemoryReservation};
use datafusion::functions_aggregate::expr_fn::array_agg;
use datafusion::logical_expr::expr::WindowFunction;
use datafusion::logical_expr::function::{PartitionEvaluatorArgs, WindowUDFFieldArgs};
use datafusion::logical_expr::{
    ColumnarValue, Distinct, Expr, JoinType, LogicalPlan, LogicalPlanBuilder, PartitionEvaluator,
    ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility, WindowFrame, WindowUDF,
    WindowUDFImpl, cast, lit,
};
use datafusion::prelude::col;

use super::page::{NodeRows, Page, selector};
use super::target::below;
use super::{CssRule, Names, Site, inputs, text};

const MOST_KNOWN: usize = 64;

pub(super) struct Sources<'a> {
    near: &'a [LogicalPlan],
    far: Vec<&'a [LogicalPlan]>,
}

impl<'a> Sources<'a> {
    pub fn new(site: &'a Site, here: &'a [LogicalPlan], outer: &'a [Vec<LogicalPlan>]) -> Self {
        let mut far: Vec<&[LogicalPlan]> = outer.iter().rev().map(Vec::as_slice).collect();
        match &site.inside {
            Some(near) => {
                far.insert(0, here);
                Sources { near, far }
            }
            None => Sources { near: here, far },
        }
    }

    fn of(&self, reference: &Expr) -> Option<(&'a LogicalPlan, usize)> {
        let at = |plans: &'a [LogicalPlan], column: &Column| {
            plans
                .iter()
                .find_map(|plan| Some((plan, plan.schema().maybe_index_of_column(column)?)))
        };
        match reference {
            Expr::Column(column) => at(self.near, column),
            Expr::OuterReferenceColumn(_, column) => {
                self.far.iter().find_map(|plans| at(plans, column))
            }
            _ => None,
        }
    }

    pub fn possible(&self, expr: &Expr) -> Option<Vec<String>> {
        few(match expr {
            Expr::Literal(value, _) if value.is_null() => Vec::new(),
            Expr::Alias(alias) => self.possible(&alias.expr)?,
            Expr::Case(case) => case
                .when_then_expr
                .iter()
                .map(|(_, then)| then)
                .chain(&case.else_expr)
                .map(|expr| self.possible(expr))
                .collect::<Option<Vec<_>>>()?
                .concat(),
            Expr::Column(_) | Expr::OuterReferenceColumn(..) => {
                let (plan, at) = self.of(expr)?;
                values(plan, at)?
            }
            Expr::Cast(cast) if text(expr).is_none() => self.possible(&cast.expr)?,
            expr => vec![text(expr)?.to_owned()],
        })
    }

    fn references(&self, selector: &Expr) -> Result<Vec<(Expr, &'a LogicalPlan, Column)>> {
        let mut references: Vec<(Expr, &LogicalPlan, Column)> = Vec::new();
        super::each(selector, &mut |expr| {
            let reference = matches!(expr, Expr::Column(_) | Expr::OuterReferenceColumn(..));
            if reference && !references.iter().any(|(known, ..)| known == expr) {
                let Some((plan, at)) = self.of(expr) else {
                    return plan_err!("css cannot find where its selector comes from: {selector}");
                };
                let (plan, at) = lowest(plan, at);
                let column = Column::from(plan.schema().qualified_field(at));
                references.push((expr.clone(), plan, column));
            }
            Ok(())
        })?;
        Ok(references)
    }

    pub fn stay_the_same(&self, selector: &Expr) -> bool {
        !selector.is_volatile()
            && self.references(selector).is_ok_and(|references| {
                references.iter().all(|(_, plan, _)| {
                    !plan
                        .exists(|plan| {
                            Ok(
                                matches!(plan, LogicalPlan::Limit(_) | LogicalPlan::Window(_))
                                    || plan.expressions().iter().any(Expr::is_volatile),
                            )
                        })
                        .unwrap_or(true)
                })
            })
    }

    pub fn every(&self, selector: &Expr, names: &mut Names) -> Result<LogicalPlanBuilder> {
        let references = self.references(selector)?;
        let mut plans: Vec<&LogicalPlan> = Vec::new();
        for (_, plan, _) in &references {
            if !plans.iter().any(|known| std::ptr::eq(*known, *plan)) {
                plans.push(plan);
            }
        }
        let mut renamed = Vec::new();
        let mut all = LogicalPlanBuilder::empty(true);
        for plan in plans {
            let mut read = Vec::new();
            for (reference, _, column) in references
                .iter()
                .filter(|(_, of, _)| std::ptr::eq(*of, plan))
            {
                let name = names.next();
                read.push(Expr::Column(column.clone()).alias(name.as_str()));
                renamed.push((reference.clone(), Expr::Column(Column::from_name(name))));
            }
            let read = LogicalPlanBuilder::from(closed(plan.clone())?)
                .project(read)?
                .distinct()?;
            all = all.cross_join(read.build()?)?;
        }
        let selector = selector.clone().transform_down(|expr| {
            Ok(
                match renamed.iter().find(|(reference, _)| *reference == expr) {
                    Some((_, column)) => Transformed::yes(column.clone()),
                    None => Transformed::no(expr),
                },
            )
        })?;
        let name = names.of("selector");
        all.project([cast(selector.data, DataType::Utf8).alias(name.as_str())])?
            .filter(col(name.as_str()).is_not_null())?
            .distinct()
    }
}

fn lowest(plan: &LogicalPlan, at: usize) -> (&LogicalPlan, usize) {
    match below(plan, at) {
        Some((input, at)) => lowest(plan.inputs()[input], at),
        None => (plan, at),
    }
}

pub(super) fn gathered(every: LogicalPlanBuilder, names: &Names) -> Result<LogicalPlan> {
    every
        .distinct()?
        .aggregate(
            Vec::<Expr>::new(),
            [array_agg(col(names.of("selector"))).alias(names.of("every"))],
        )?
        .build()
}

fn closed(plan: LogicalPlan) -> Result<LogicalPlan> {
    let mut plan = plan;
    while let LogicalPlan::Filter(filter) = &plan
        && plan.contains_outer_reference()
    {
        plan = filter.input.as_ref().clone();
    }
    if matches!(plan, LogicalPlan::Subquery(_)) {
        return Ok(plan);
    }
    if plan.contains_outer_reference() {
        return plan_err!("css cannot take a selector from rows that depend on an outer question");
    }
    Ok(plan
        .map_children(|child| closed(child).map(Transformed::yes))?
        .data)
}

fn values(plan: &LogicalPlan, at: usize) -> Option<Vec<String>> {
    let within = inputs(plan);
    let sources = Sources {
        near: &within,
        far: Vec::new(),
    };
    few(match plan {
        LogicalPlan::Values(values) => {
            let rows = values.values.iter().map(|row| sources.possible(&row[at]));
            rows.collect::<Option<Vec<_>>>()?.concat()
        }
        LogicalPlan::Projection(projection) => sources.possible(projection.expr.get(at)?)?,
        LogicalPlan::Distinct(Distinct::All(input)) => values(input, at)?,
        plan => {
            let (input, at) = below(plan, at)?;
            values(plan.inputs()[input], at)?
        }
    })
}

fn few(mut known: Vec<String>) -> Option<Vec<String>> {
    known.sort_unstable();
    known.dedup();
    (known.len() <= MOST_KNOWN).then_some(known)
}

pub(super) fn pairs(
    rule: &CssRule,
    every: LogicalPlan,
    names: &Names,
    name: &str,
) -> Result<LogicalPlan> {
    let formats = LogicalPlanBuilder::scan("captures", Arc::clone(&rule.captures), None)?
        .project([
            col("captures.capture_id").alias(names.of("capture")),
            col("captures.format").eq(lit("xml")).alias(names.of("xml")),
        ])?
        .build()?;
    let dom = LogicalPlanBuilder::scan("dom", Arc::clone(&rule.dom), None)?
        .join(
            formats,
            JoinType::Inner,
            (vec!["dom.capture_id".to_owned()], vec![names.of("capture")]),
            None,
        )?
        .build()?;
    let mut arguments: Vec<Expr> = NodeRows::COLUMNS
        .iter()
        .map(|name| col(format!("dom.{name}")))
        .collect();
    arguments.extend([col(names.of("every")), col(names.of("xml"))]);
    let mut page = WindowFunction::new(
        Arc::new(WindowUDF::from(MatchPage {
            signature: Signature::variadic_any(Volatility::Immutable),
            memory: Arc::clone(&rule.memory),
        })),
        arguments,
    );
    page.params.partition_by = vec![col("dom.capture_id")];
    page.params.order_by = vec![col("dom.node_index").sort(true, false)];
    page.params.window_frame = WindowFrame::new(Some(true));
    let selector = names.of("selector");
    LogicalPlanBuilder::from(every)
        .cross_join(dom)?
        .window([Expr::from(page).alias(selector.as_str())])?
        .project([
            col("dom.capture_id").alias(names.of("capture")),
            col("dom.node_index").alias(names.of("node")),
            col(selector.as_str()),
        ])?
        .filter(col(selector.as_str()).is_not_null())?
        .unnest_column(selector.as_str())?
        .alias(name)?
        .build()
}

pub(super) fn lists(pairs: LogicalPlan, names: &Names, name: &str) -> Result<LogicalPlan> {
    LogicalPlanBuilder::from(pairs)
        .aggregate(
            [col(names.of("capture")), col(names.of("node"))],
            [array_agg(col(names.of("selector"))).alias(names.of("selectors"))],
        )?
        .alias(name)?
        .build()
}

pub(super) fn among(every: Expr, selectors: Expr, wanted: Expr) -> Expr {
    ScalarUDF::from(Among {
        signature: Signature::any(3, Volatility::Immutable),
    })
    .call(vec![every, selectors, cast(wanted, DataType::Utf8)])
}

pub(super) fn checked(wanted: Expr) -> Expr {
    ScalarUDF::from(Checked {
        signature: Signature::any(1, Volatility::Immutable),
    })
    .call(vec![cast(wanted, DataType::Utf8)])
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct Checked {
    signature: Signature,
}

impl ScalarUDFImpl for Checked {
    fn name(&self) -> &str {
        "__css_checked"
    }

    fn signature(&self) -> &Signature {
        &self.signature
    }

    fn return_type(&self, _arguments: &[DataType]) -> Result<DataType> {
        Ok(DataType::Utf8)
    }

    fn invoke_with_args(&self, arguments: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let wanted = arguments.args[0].to_array(arguments.number_rows)?;
        let selectors: BTreeSet<&str> = wanted.as_string::<i32>().iter().flatten().collect();
        for wanted in selectors {
            selector(wanted).map_err(DataFusionError::Execution)?;
        }
        Ok(ColumnarValue::Array(wanted))
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct Among {
    signature: Signature,
}

impl ScalarUDFImpl for Among {
    fn name(&self) -> &str {
        "__css_among"
    }

    fn signature(&self) -> &Signature {
        &self.signature
    }

    fn return_type(&self, _arguments: &[DataType]) -> Result<DataType> {
        Ok(DataType::Boolean)
    }

    fn invoke_with_args(&self, arguments: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let columns = ColumnarValue::values_to_arrays(&arguments.args)?;
        let (every, selectors) = (columns[0].as_list(), columns[1].as_list());
        let wanted = columns[2].as_string::<i32>();
        let has = |lists: &ListArray, row: usize| {
            let offsets = lists.value_offsets();
            let texts = lists.values().as_string::<i32>();
            lists.is_valid(row)
                && (offsets[row] as usize..offsets[row + 1] as usize)
                    .any(|at| texts.is_valid(at) && texts.value(at) == wanted.value(row))
        };
        let mut usable: BTreeSet<&str> = BTreeSet::new();
        let mut answers = Vec::with_capacity(wanted.len());
        for row in 0..wanted.len() {
            if wanted.is_null(row) {
                answers.push(None);
                continue;
            }
            let text = wanted.value(row);
            if !has(every, row) {
                return Err(DataFusionError::Execution(format!(
                    "the selector '{text}' given to css was not there when its pages were read; give css selectors that stay the same while the question runs"
                )));
            }
            let matches = has(selectors, row);
            if !matches && !usable.contains(text) {
                selector(text).map_err(DataFusionError::Execution)?;
                usable.insert(text);
            }
            answers.push(Some(matches));
        }
        let answers = BooleanArray::from(answers);
        Ok(ColumnarValue::Array(Arc::new(answers)))
    }
}

#[derive(Debug)]
struct MatchPage {
    signature: Signature,
    memory: Arc<dyn MemoryPool>,
}

impl PartialEq for MatchPage {
    fn eq(&self, other: &Self) -> bool {
        self.signature == other.signature
    }
}

impl Eq for MatchPage {}

impl Hash for MatchPage {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.signature.hash(state);
    }
}

impl WindowUDFImpl for MatchPage {
    fn name(&self) -> &str {
        "__css_match_page"
    }

    fn signature(&self) -> &Signature {
        &self.signature
    }

    fn partition_evaluator(
        &self,
        _arguments: PartitionEvaluatorArgs,
    ) -> Result<Box<dyn PartitionEvaluator>> {
        Ok(Box::new(MatchRows {
            memory: MemoryConsumer::new("css").register(&self.memory),
        }))
    }

    fn field(&self, arguments: WindowUDFFieldArgs) -> Result<FieldRef> {
        let item = Field::new_list_field(DataType::Utf8, true);
        let list = DataType::List(Arc::new(item));
        Ok(Arc::new(Field::new(arguments.name(), list, true)))
    }
}

#[derive(Debug)]
struct MatchRows {
    memory: MemoryReservation,
}

impl PartitionEvaluator for MatchRows {
    fn evaluate_all(&mut self, columns: &[ArrayRef], rows: usize) -> Result<ArrayRef> {
        let malformed = || DataFusionError::Execution("dom rows are malformed".to_owned());
        let nodes = NodeRows::new(columns).ok_or_else(malformed)?;
        let after = columns.get(NodeRows::COLUMNS.len()..).unwrap_or_default();
        let [every, xml, ..] = after else {
            return Err(malformed());
        };
        let every = every.as_list_opt::<i32>().ok_or_else(malformed)?;
        let xml = xml.as_boolean_opt().ok_or_else(malformed)?;
        let mut page = Page::new(xml.is_valid(0) && xml.value(0));
        let mut selectors = Vec::new();
        if every.is_valid(0) {
            let every = every.value(0);
            for text in every.as_string::<i32>().iter().flatten() {
                if let Ok(selector) = selector(text) {
                    selectors.push((text.to_owned(), selector));
                }
            }
            for row in 0..rows {
                page.add(&nodes, row);
            }
        }
        let mut found: Vec<Vec<u32>> = vec![Vec::new(); rows];
        let mut bytes = page.bytes() + rows * size_of::<Vec<u32>>();
        self.memory.try_resize(bytes)?;
        for (at, (text, selector)) in selectors.iter().enumerate() {
            let matched = page.matches(selector, &|| false);
            bytes += matched.len() * (text.len() + 4 * size_of::<u32>());
            self.memory.try_resize(bytes)?;
            for node_index in matched {
                let row = nodes.node_index.values().binary_search(&node_index);
                let at = u32::try_from(at).map_err(|_| malformed())?;
                found[row.map_err(|_| malformed())?].push(at);
            }
        }
        let mut lists = ListBuilder::new(StringBuilder::new());
        for found in found {
            if found.is_empty() {
                lists.append_null();
            } else {
                lists.append_value(found.iter().map(|&at| Some(&selectors[at as usize].0)));
            }
        }
        self.memory.free();
        Ok(Arc::new(lists.finish()))
    }
}
