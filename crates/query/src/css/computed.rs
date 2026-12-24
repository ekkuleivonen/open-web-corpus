use std::sync::Arc;

use datafusion::arrow::array::{
    Array, ArrayRef, AsArray, BooleanArray, ListArray, ListBuilder, StringBuilder,
};
use datafusion::arrow::datatypes::{DataType, Field, FieldRef};
use datafusion::common::{DataFusionError, Result, ScalarValue};
use datafusion::functions_aggregate::expr_fn::array_agg;
use datafusion::logical_expr::expr::WindowFunction;
use datafusion::logical_expr::function::{PartitionEvaluatorArgs, WindowUDFFieldArgs};
use datafusion::logical_expr::{
    ColumnarValue, Distinct, Expr, LogicalPlan, LogicalPlanBuilder, PartitionEvaluator,
    ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, TableSource, Volatility, WindowFrame,
    WindowUDF, WindowUDFImpl, cast, lit,
};
use datafusion::prelude::col;

use super::page::{NodeRows, Page, selector};
use super::{has_columns, keeps_rows, matched_nodes, sides, text};

const MOST_KNOWN: usize = 64;

pub(super) struct Computed {
    pub every: Every,
    pub matched: LogicalPlan,
}

pub(super) enum Every {
    Known(Expr),
    Asked(LogicalPlan),
}

pub(super) fn computed(
    dom: &Arc<dyn TableSource>,
    sources: &[LogicalPlan],
    expr: &Expr,
    name: &str,
) -> Result<Computed> {
    let known = sources
        .iter()
        .find_map(|source| possible(source, expr))
        .filter(|known| !known.is_empty());
    let Some(known) = known else {
        return asked(dom, sources, expr, name);
    };
    let mut parts = known.iter().enumerate().map(|(at, known)| {
        LogicalPlanBuilder::from(matched_nodes(dom, known, &format!("{name}_{at}"))?)
            .project([
                col("__css_capture"),
                col("__css_node"),
                lit(known.as_str()).alias("__css_selector"),
            ])?
            .build()
    });
    let mut matched = LogicalPlanBuilder::from(parts.next().transpose()?.unwrap_or_default());
    for part in parts {
        matched = matched.union(part?)?;
    }
    let every: Vec<_> = known.into_iter().map(ScalarValue::from).collect();
    let every = ScalarValue::List(ScalarValue::new_list_nullable(&every, &DataType::Utf8));
    Ok(Computed {
        every: Every::Known(lit(every)),
        matched: matched.alias(name)?.build()?,
    })
}

fn asked(
    dom: &Arc<dyn TableSource>,
    sources: &[LogicalPlan],
    expr: &Expr,
    name: &str,
) -> Result<Computed> {
    let source = match sources.iter().find(|source| has_columns(source, expr)) {
        Some(source) => source.clone(),
        None => {
            let mut all = LogicalPlanBuilder::empty(true);
            for source in sources {
                all = all.cross_join(source.clone())?;
            }
            all.build()?
        }
    };
    let selector = cast(expr.clone(), DataType::Utf8);
    let every = LogicalPlanBuilder::from(source)
        .filter(selector.clone().is_not_null())?
        .project([selector.alias("__css_selector")])?
        .distinct()?
        .aggregate(
            Vec::<Expr>::new(),
            [array_agg(col("__css_selector")).alias("__css_every")],
        )?
        .build()?;
    let mut arguments: Vec<Expr> = NodeRows::COLUMNS
        .iter()
        .map(|name| col(format!("dom.{name}")))
        .collect();
    arguments.push(col("__css_every"));
    let mut page = WindowFunction::new(
        Arc::new(WindowUDF::from(MatchPage {
            signature: Signature::variadic_any(Volatility::Immutable),
        })),
        arguments,
    );
    page.params.partition_by = vec![col("dom.capture_id")];
    page.params.order_by = vec![col("dom.node_index").sort(true, false)];
    page.params.window_frame = WindowFrame::new(Some(true));
    let dom = LogicalPlanBuilder::scan("dom", Arc::clone(dom), None)?.build()?;
    let matched = LogicalPlanBuilder::from(every.clone())
        .cross_join(dom)?
        .window([Expr::from(page).alias("__css_selector")])?
        .project([
            col("dom.capture_id").alias("__css_capture"),
            col("dom.node_index").alias("__css_node"),
            col("__css_selector"),
        ])?
        .filter(col("__css_selector").is_not_null())?
        .unnest_column("__css_selector")?
        .alias(name)?
        .build()?;
    Ok(Computed {
        every: Every::Asked(every),
        matched,
    })
}

pub(super) fn selectors_by_node(matched: LogicalPlan, name: &str) -> Result<LogicalPlan> {
    LogicalPlanBuilder::from(matched)
        .aggregate(
            [col("__css_capture"), col("__css_node")],
            [array_agg(col("__css_selector")).alias("__css_selectors")],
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

fn possible(plan: &LogicalPlan, expr: &Expr) -> Option<Vec<String>> {
    let known = match expr {
        Expr::Literal(value, _) if value.is_null() => Vec::new(),
        Expr::Alias(alias) => possible(plan, &alias.expr)?,
        Expr::Case(case) => case
            .when_then_expr
            .iter()
            .map(|(_, then)| then)
            .chain(&case.else_expr)
            .map(|expr| possible(plan, expr))
            .collect::<Option<Vec<_>>>()?
            .concat(),
        Expr::Column(column) => at(plan, plan.schema().maybe_index_of_column(column)?)?,
        Expr::Cast(cast) if text(expr).is_none() => possible(plan, &cast.expr)?,
        expr => vec![text(expr)?.to_owned()],
    };
    few(known)
}

fn at(plan: &LogicalPlan, column: usize) -> Option<Vec<String>> {
    let known = match plan {
        LogicalPlan::Values(values) => values
            .values
            .iter()
            .map(|row| possible(plan, &row[column]))
            .collect::<Option<Vec<_>>>()?
            .concat(),
        LogicalPlan::Projection(projection) => {
            possible(&projection.input, projection.expr.get(column)?)?
        }
        LogicalPlan::Distinct(Distinct::All(input)) => at(input, column)?,
        LogicalPlan::Join(join) => {
            let left = join.left.schema().fields().len();
            match sides(join) {
                [0, 1] if column >= left => at(&join.right, column - left)?,
                [1] => at(&join.right, column)?,
                _ => at(&join.left, column)?,
            }
        }
        plan if keeps_rows(plan) => at(plan.inputs().first()?, column)?,
        _ => return None,
    };
    few(known)
}

fn few(mut known: Vec<String>) -> Option<Vec<String>> {
    known.sort_unstable();
    known.dedup();
    (known.len() <= MOST_KNOWN && known.iter().all(|text| selector(text).is_ok())).then_some(known)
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
        let answers: BooleanArray = (0..wanted.len())
            .map(|row| match wanted.is_valid(row) {
                false => Ok(None),
                true if has(every, row) => Ok(Some(has(selectors, row))),
                true => Err(DataFusionError::Execution(format!(
                    "the selector '{}' given to css was not there when its pages were read; give css selectors that stay the same while the question runs",
                    wanted.value(row)
                ))),
            })
            .collect::<Result<_>>()?;
        Ok(ColumnarValue::Array(Arc::new(answers)))
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct MatchPage {
    signature: Signature,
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
        Ok(Box::new(MatchRows))
    }

    fn field(&self, arguments: WindowUDFFieldArgs) -> Result<FieldRef> {
        let item = Field::new_list_field(DataType::Utf8, true);
        let list = DataType::List(Arc::new(item));
        Ok(Arc::new(Field::new(arguments.name(), list, true)))
    }
}

#[derive(Debug)]
struct MatchRows;

impl PartitionEvaluator for MatchRows {
    fn evaluate_all(&mut self, columns: &[ArrayRef], rows: usize) -> Result<ArrayRef> {
        let malformed = || DataFusionError::Execution("dom rows are malformed".to_owned());
        let nodes = NodeRows::new(columns).ok_or_else(malformed)?;
        let every = columns
            .get(NodeRows::COLUMNS.len())
            .and_then(|every| every.as_list_opt::<i32>())
            .ok_or_else(malformed)?;
        let mut found = vec![Vec::new(); rows];
        if every.is_valid(0) {
            let mut page = Page::default();
            for row in 0..rows {
                page.add(&nodes, row);
            }
            let every = every.value(0);
            for text in every.as_string::<i32>().iter().flatten() {
                let selector = selector(text).map_err(DataFusionError::Execution)?;
                for node_index in page.matches(&selector) {
                    let row = nodes.node_index.values().binary_search(&node_index);
                    found[row.map_err(|_| malformed())?].push(text.to_owned());
                }
            }
        }
        let mut lists = ListBuilder::new(StringBuilder::new());
        for found in found {
            if found.is_empty() {
                lists.append_null();
            } else {
                lists.append_value(found.into_iter().map(Some));
            }
        }
        Ok(Arc::new(lists.finish()))
    }
}
