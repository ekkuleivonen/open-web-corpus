mod known;
mod live;
mod page;
mod target;

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use datafusion::arrow::datatypes::DataType;
use datafusion::catalog::TableProvider;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{Column, DFSchema, DataFusionError, Result, ScalarValue, plan_err};
use datafusion::config::ConfigOptions;
use datafusion::datasource::provider_as_source;
use datafusion::execution::memory_pool::MemoryPool;
use datafusion::logical_expr::expr::Case;
use datafusion::logical_expr::simplify::SimplifyContext;
use datafusion::logical_expr::utils::split_conjunction;
use datafusion::logical_expr::{
    ColumnarValue, Distinct, DistinctOn, Expr, ExprSchemable, GroupingSet, JoinType, LogicalPlan,
    LogicalPlanBuilder, Projection, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature,
    TableSource, Volatility, cast, lit, try_cast,
};
use datafusion::optimizer::AnalyzerRule;
use datafusion::optimizer::simplify_expressions::ExprSimplifier;
use datafusion::prelude::col;

use known::known;
use live::Pages;
pub(crate) use page::{NodeRows, Page, Selector, no_format};
pub(crate) use target::strays;
use target::{
    Extra, PageOf, expose, find, first_shown, has_columns, is_outside, node_columns, resolve,
};

#[derive(Debug, PartialEq, Eq, Hash)]
struct Css {
    signature: Signature,
    may_be_unusable: bool,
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
    css(false)
}

fn css(may_be_unusable: bool) -> ScalarUDF {
    ScalarUDF::from(Css {
        signature: Signature::variadic_any(Volatility::Immutable),
        may_be_unusable,
    })
}

#[derive(Clone)]
struct Call {
    node: Option<Expr>,
    selector: Expr,
    may_be_unusable: bool,
}

impl Call {
    fn read(expr: &Expr) -> Result<Call> {
        let Expr::ScalarFunction(function) = expr else {
            return plan_err!("css is a function");
        };
        let own = function.func.inner().as_ref().downcast_ref::<Css>();
        let may_be_unusable = own.is_some_and(|css| css.may_be_unusable);
        match function.args.as_slice() {
            [selector] => Ok(Call {
                node: None,
                selector: selector.clone(),
                may_be_unusable,
            }),
            [node, selector] => Ok(Call {
                node: Some(node.clone()),
                selector: selector.clone(),
                may_be_unusable,
            }),
            _ => plan_err!(
                "css takes a selector, or a node_index and a selector, as in css(d.node_index, 'h2')"
            ),
        }
    }

    fn with(&self, selector: &str) -> Expr {
        let node = self.node.iter().cloned();
        css(self.may_be_unusable).call(node.chain([lit(selector)]).collect())
    }
}

impl fmt::Display for Call {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match text(&self.selector) {
            Some(selector) => write!(f, "'{selector}'"),
            None => write!(f, "{}", self.selector),
        }
    }
}

fn is_call(expr: &Expr) -> bool {
    matches!(expr, Expr::ScalarFunction(function) if function.name() == "css")
}

fn text(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Literal(value, _) => value.try_as_str().flatten(),
        Expr::Cast(cast) => text(&cast.expr),
        _ => None,
    }
}

fn each(expr: &Expr, visit: &mut dyn FnMut(&Expr) -> Result<()>) -> Result<()> {
    expr.apply(|expr| {
        visit(expr)?;
        Ok(TreeNodeRecursion::Continue)
    })?;
    Ok(())
}

fn each_call(plan: &LogicalPlan, visit: &mut dyn FnMut(&Expr) -> Result<()>) -> Result<()> {
    for expr in plan.expressions() {
        each(&expr, &mut |expr| {
            if is_call(expr) {
                visit(expr)?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

pub(crate) struct CssRule {
    dom: Arc<dyn TableSource>,
    captures: Arc<dyn TableSource>,
    pages: Arc<Pages>,
}

impl CssRule {
    pub fn new(
        dom: Arc<dyn TableProvider>,
        captures: Arc<dyn TableProvider>,
        memory: &Arc<dyn MemoryPool>,
    ) -> CssRule {
        CssRule {
            dom: provider_as_source(dom),
            captures: provider_as_source(captures),
            pages: Arc::new(Pages::new(memory)),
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

    fn analyze(&self, plan: LogicalPlan, config: &ConfigOptions) -> Result<LogicalPlan> {
        let mut asked = false;
        plan.apply_with_subqueries(|plan| {
            each_call(plan, &mut |_| {
                asked = true;
                Ok(())
            })?;
            Ok(TreeNodeRecursion::Continue)
        })?;
        if !asked {
            return Ok(plan);
        }
        let mut rewrite = Rewrite {
            rule: self,
            config,
            names: Names::unused_in(&plan)?,
        };
        let before = Arc::clone(plan.schema());
        let plan = restored(rewrite.plan(plan, &[])?, &before)?;
        plan.apply_with_subqueries(|plan| {
            each_call(plan, &mut |expr| {
                let call = Call::read(expr)?;
                if text(&call.selector).is_none() || expr.contains_outer() {
                    return plan_err!("css({call}) cannot tell which node to test here");
                }
                Ok(())
            })?;
            Ok(TreeNodeRecursion::Continue)
        })?;
        Ok(plan)
    }
}

struct Names {
    prefix: String,
    used: usize,
}

impl Names {
    fn unused_in(plan: &LogicalPlan) -> Result<Names> {
        let mut taken = BTreeSet::new();
        plan.apply_with_subqueries(|plan| {
            for (relation, field) in plan.schema().iter() {
                taken.insert(field.name().clone());
                taken.extend(relation.map(|relation| relation.table().to_owned()));
            }
            Ok(TreeNodeRecursion::Continue)
        })?;
        let mut prefix = "__css".to_owned();
        while taken.iter().any(|name| name.starts_with(&prefix)) {
            prefix.push('_');
        }
        Ok(Names { prefix, used: 0 })
    }

    fn next(&mut self) -> String {
        self.used += 1;
        self.of(&self.used.to_string())
    }

    fn of(&self, what: &str) -> String {
        format!("{}_{what}", self.prefix)
    }
}

struct Rewrite<'a> {
    rule: &'a CssRule,
    config: &'a ConfigOptions,
    names: Names,
}

struct Site {
    written: Expr,
    call: Call,
    within: bool,
}

const MOST_KNOWN: usize = 64;

type Scopes<'a> = &'a [Vec<LogicalPlan>];

impl Rewrite<'_> {
    fn plan(&mut self, plan: LogicalPlan, outer: Scopes) -> Result<LogicalPlan> {
        let plan = match plan {
            LogicalPlan::Join(join) if is_lateral(&join.right) => {
                let left = self.plan(join.left.as_ref().clone(), outer)?;
                let outer = [outer, &[vec![left.clone()]]].concat();
                let right = self.plan(join.right.as_ref().clone(), &outer)?;
                let join = LogicalPlan::Join(join);
                join.with_new_exprs(join.expressions(), vec![left, right])?
            }
            plan => {
                let widens = lets_columns_through(&plan);
                let plan = plan.map_children(|child| {
                    let before = Arc::clone(child.schema());
                    let child = self.plan(child, outer)?;
                    Ok(Transformed::yes(match widens {
                        true => child,
                        false => restored(child, &before)?,
                    }))
                })?;
                match widens {
                    true => plan.data.recompute_schema()?,
                    false => plan.data,
                }
            }
        };
        let scopes = [outer, &[inputs(&plan)]].concat();
        let mut plan = plan
            .map_subqueries(|subquery| self.plan(subquery, &scopes).map(Transformed::yes))?
            .data;
        plan = self.linked(plan, outer)?;
        plan = self.written_out(plan, outer)?;
        loop {
            let sites = self.sites(&plan)?;
            if sites.is_empty() {
                break;
            }
            plan = self.answer(plan, sites)?;
        }
        if let LogicalPlan::Subquery(subquery) = &mut plan {
            subquery.outer_ref_columns = subquery.subquery.all_out_ref_exprs();
        }
        Ok(plan)
    }

    fn linked(&mut self, plan: LogicalPlan, outer: Scopes) -> Result<LogicalPlan> {
        let LogicalPlan::Filter(filter) = &plan else {
            return Ok(plan);
        };
        let mut input = filter.input.as_ref().clone();
        let mut answers = Vec::new();
        for expr in split_conjunction(&filter.predicate) {
            if !is_call(expr) || answers.iter().any(|(known, _)| known == expr) {
                continue;
            }
            let mut call = Call::read(expr)?;
            let selector = &call.selector;
            if !selector.contains_outer()
                || !selector.column_refs().is_empty()
                || call.node.as_ref().is_some_and(Expr::contains_outer)
            {
                continue;
            }
            let inside = from_inside(selector.clone())?;
            let mut sources = outer.iter().rev().flatten();
            let Some(source) = sources.find(|source| has_columns(source, &inside)) else {
                continue;
            };
            let (source, inside) = match &inside {
                Expr::Column(column) if !reads_the_same_twice(source)? => {
                    let at = source.schema().index_of_column(column)?;
                    let (source, at) = first_shown(source, at);
                    let column = Column::from(source.schema().qualified_field(at));
                    (source, Expr::Column(column))
                }
                _ => (source, inside),
            };
            if inside.is_volatile() || !reads_the_same_twice(source)? {
                continue;
            }
            let name = self.names.next();
            let shown = Expr::Column(Column::new(Some(name.as_str()), self.names.of("selector")));
            let selectors = LogicalPlanBuilder::from(source.clone())
                .project([cast(inside, DataType::Utf8).alias(self.names.of("selector"))])?
                .distinct()?
                .alias(name)?
                .build()?;
            input = LogicalPlanBuilder::from(input)
                .cross_join(selectors)?
                .build()?;
            let same = shown.clone().eq(live::usable(selector.clone()));
            let node = call.node.take().into_iter();
            let matches = css(true).call(node.chain([shown]).collect());
            answers.push((expr.clone(), matches.and(same)));
        }
        if answers.is_empty() {
            return Ok(plan);
        }
        replaced(plan, vec![input], &answers)
    }

    fn written_out(&self, plan: LogicalPlan, outer: Scopes) -> Result<LogicalPlan> {
        let mut asked = false;
        each_call(&plan, &mut |_| {
            asked = true;
            Ok(())
        })?;
        if !asked {
            return Ok(plan);
        }
        let near = inputs(&plan);
        let write_out = |expr: Expr| {
            if !is_call(&expr) {
                return Ok(Transformed::no(expr));
            }
            let mut call = Call::read(&expr)?;
            let chosen = call
                .selector
                .exists(|expr| Ok(matches!(expr, Expr::Case(_))))?;
            call.selector = self.simplified(call.selector)?;
            if let Some(selector) = text(&call.selector) {
                return match page::selector(selector) {
                    Ok(_) => Ok(Transformed::yes(call.with(selector))),
                    Err(_) if chosen => Ok(Transformed::no(expr)),
                    Err(error) => plan_err!("{error}"),
                };
            }
            let Some(mut known) = known(&call.selector, &near, outer) else {
                return Ok(Transformed::no(expr));
            };
            let usable = |selector: &String| page::selector(selector).is_ok();
            if call.may_be_unusable {
                known.retain(usable);
            }
            if known.len() > MOST_KNOWN || !known.iter().all(usable) {
                return Ok(Transformed::no(expr));
            }
            let answer = one_of(&call, &known);
            Ok(Transformed::yes(answer))
        };
        rebuilt(plan, near.clone(), |expr| {
            Ok(expr.transform_up(write_out)?.data)
        })
    }

    fn sites(&self, plan: &LogicalPlan) -> Result<Vec<Site>> {
        let mut sites: Vec<Site> = Vec::new();
        let inputs = inputs(plan);
        let mut found = |written: &Expr, within: bool| -> Result<()> {
            let call = Call::read(written)?;
            let mut nested = false;
            for part in call.node.iter().chain([&call.selector]) {
                each(part, &mut |part| {
                    nested |= is_call(part);
                    Ok(())
                })?;
            }
            let outside = call.node.as_ref().is_some_and(is_outside);
            let reaches = |node: &Expr| {
                let mut columns = node_columns(node, true).into_iter();
                columns.all(|column| find(&inputs, &column).is_some())
            };
            let here = match within {
                true => outside && call.node.as_ref().is_some_and(reaches),
                false => !outside,
            };
            if here && !nested && !sites.iter().any(|site| site.written == *written) {
                sites.push(Site {
                    written: written.clone(),
                    call,
                    within,
                });
            }
            Ok(())
        };
        for expr in plan.expressions() {
            let ours =
                matches!(&expr, Expr::Alias(alias) if alias.name.starts_with(&self.names.prefix));
            if !ours {
                each(&expr, &mut |expr| match is_call(expr) {
                    true => found(expr, false),
                    false => Ok(()),
                })?;
            }
        }
        let mut within = |plan: &LogicalPlan| {
            plan.apply_with_subqueries(|plan| {
                each_call(plan, &mut |expr| found(expr, true))?;
                Ok(TreeNodeRecursion::Continue)
            })
        };
        plan.apply_subqueries(&mut within)?;
        if let LogicalPlan::Join(join) = plan
            && is_lateral(&join.right)
        {
            within(&join.right)?;
        }
        Ok(sites)
    }

    fn answer(&mut self, plan: LogicalPlan, sites: Vec<Site>) -> Result<LogicalPlan> {
        let here = inputs(&plan);
        let mut inputs = here.clone();
        let mut answers = Vec::new();
        let mut elsewhere = Vec::new();
        for site in sites {
            let target = resolve(&here, &site.call, site.within, &self.names.prefix)?;
            let mut shown = |extra| {
                let PageOf::Row(path) = &target.page else {
                    return plan_err!("css lost the dom rows it tests");
                };
                let input = &mut inputs[target.input];
                let (exposed, column) = expose(input, path, extra, &self.names.next())?;
                *input = exposed;
                Ok(column)
            };
            let capture = match (&target.page, text(&site.call.selector)) {
                (PageOf::Row(_), Some(selector)) => {
                    answers.push((site.written.clone(), shown(Extra::Matches(selector))?));
                    continue;
                }
                (PageOf::Row(_), None) => shown(Extra::Column("capture_id"))?,
                (PageOf::Capture(capture), _) => capture.clone(),
            };
            let node = match (&site.call.node, &target.node) {
                (Some(node), _) => node.clone(),
                (None, Some(node)) => Expr::Column(node.clone()),
                (None, None) => Expr::Column(shown(Extra::Column("node_index"))?),
            };
            let input = inputs[target.input].schema();
            let known = Expr::Column(capture.clone()).get_type(input)?;
            if !known.is_string() && !known.is_null() {
                return plan_err!("css cannot find a page by a capture_id of type {known}");
            }
            if let Some(column) = target.node.as_ref().filter(|node| input.has_column(node)) {
                live::is_whole(&Expr::Column(column.clone()).get_type(input)?)?;
            }
            elsewhere.push((site, target, capture, node));
        }
        let mut answers = answers
            .into_iter()
            .map(|(written, column)| {
                let within = written.contains_outer();
                Ok((written, placed(within, column, &inputs)?))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut pages: Vec<(usize, Column, Column)> = Vec::new();
        for (site, target, capture, node) in elsewhere {
            let name = self.names.next();
            let input = &mut inputs[target.input];
            let column = target.node.filter(|node| input.schema().has_column(node));
            if let (Some(selector), Some(column)) = (text(&site.call.selector), column) {
                let read = self.lookup(selector, &name)?;
                *input = self.beside(
                    input,
                    read,
                    &name,
                    &[("capture", capture), ("node", column)],
                )?;
                let matches = self.column(&name, "matches");
                answers.push((site.written, placed(site.within, matches, &inputs)?));
                continue;
            }
            let kept = pages
                .iter()
                .find(|(at, known, _)| *at == target.input && *known == capture);
            let page = match kept {
                Some((_, _, page)) => page.clone(),
                None => {
                    let read = self.rule.pages.read(self.rule, &self.names, &name)?;
                    *input = self.beside(input, read, &name, &[("capture", capture.clone())])?;
                    let page = self.column(&name, "page");
                    pages.push((target.input, capture, page.clone()));
                    page
                }
            };
            let page = placed(site.within, page, &inputs)?;
            let (selector, unusable) = (site.call.selector, site.call.may_be_unusable);
            let matches = self.rule.pages.matches(page, node, selector, unusable);
            answers.push((site.written, matches));
        }
        replaced(plan, inputs, &answers)
    }

    fn column(&self, relation: &str, what: &str) -> Column {
        Column::new(Some(relation), self.names.of(what))
    }

    fn beside(
        &self,
        input: &LogicalPlan,
        read: LogicalPlan,
        name: &str,
        on: &[(&str, Column)],
    ) -> Result<LogicalPlan> {
        let on = on.iter().map(|(what, key)| {
            let found = Expr::Column(self.column(name, what));
            let of = read
                .schema()
                .qualified_field_from_column(&self.column(name, what))?;
            let key = Expr::Column(key.clone());
            let known = key.get_type(input.schema())?;
            let same = known == *of.1.data_type();
            let key = if same {
                key
            } else {
                try_cast(key, of.1.data_type().clone())
            };
            Ok((key, found))
        });
        let on: (Vec<Expr>, Vec<Expr>) = on.collect::<Result<Vec<_>>>()?.into_iter().unzip();
        LogicalPlanBuilder::from(input.clone())
            .join_with_expr_keys(read, JoinType::Left, on, None)?
            .build()
    }

    fn simplified(&self, selector: Expr) -> Result<Expr> {
        let config = Arc::new(self.config.clone());
        let context = SimplifyContext::builder()
            .with_config_options(config)
            .build();
        if !selector.column_refs().is_empty() || selector.contains_outer() {
            return Ok(selector);
        }
        ExprSimplifier::new(context).simplify(selector)
    }

    fn lookup(&self, selector: &str, name: &str) -> Result<LogicalPlan> {
        let dom = LogicalPlanBuilder::scan("dom", Arc::clone(&self.rule.dom), None)?.build()?;
        let (dom, matches) = expose(&dom, &[], Extra::Matches(selector), name)?;
        LogicalPlanBuilder::from(dom)
            .project([
                col("dom.capture_id").alias(self.names.of("capture")),
                col("dom.node_index").alias(self.names.of("node")),
                Expr::Column(matches).alias(self.names.of("matches")),
            ])?
            .alias(name)?
            .build()
    }
}

fn one_of(call: &Call, known: &BTreeSet<String>) -> Expr {
    if known.is_empty() {
        return lit(ScalarValue::Boolean(None));
    }
    let same = known.iter().map(|selector| {
        (
            Box::new(lit(selector.as_str())),
            Box::new(call.with(selector)),
        )
    });
    Expr::Case(Case {
        expr: Some(Box::new(cast(call.selector.clone(), DataType::Utf8))),
        when_then_expr: same.collect(),
        else_expr: None,
    })
}

fn inputs(plan: &LogicalPlan) -> Vec<LogicalPlan> {
    plan.inputs().into_iter().cloned().collect()
}

fn lets_columns_through(plan: &LogicalPlan) -> bool {
    target::joins_items(plan)
        || matches!(
            plan,
            LogicalPlan::Projection(_)
                | LogicalPlan::Aggregate(_)
                | LogicalPlan::SubqueryAlias(_)
                | LogicalPlan::Distinct(Distinct::On(_))
        )
}

fn is_lateral(plan: &LogicalPlan) -> bool {
    match plan {
        LogicalPlan::Subquery(_) => true,
        LogicalPlan::SubqueryAlias(alias) => is_lateral(&alias.input),
        _ => false,
    }
}

fn reads_the_same_twice(plan: &LogicalPlan) -> Result<bool> {
    let mut same = true;
    plan.apply_with_subqueries(|plan| {
        let mut exprs = plan.expressions().into_iter();
        same &= !matches!(plan, LogicalPlan::Limit(_) | LogicalPlan::Window(_))
            && !exprs.any(|expr| expr.is_volatile() || expr.contains_outer());
        Ok(TreeNodeRecursion::Continue)
    })?;
    Ok(same)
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

fn placed(within: bool, column: Column, inputs: &[LogicalPlan]) -> Result<Expr> {
    if !within {
        return Ok(Expr::Column(column));
    }
    let Some((input, at)) = find(inputs, &column) else {
        return plan_err!("css lost the rows it tests");
    };
    let field = Arc::clone(&inputs[input].schema().fields()[at]);
    Ok(Expr::OuterReferenceColumn(field, column))
}

fn replaced(
    plan: LogicalPlan,
    mut inputs: Vec<LogicalPlan>,
    answers: &[(Expr, Expr)],
) -> Result<LogicalPlan> {
    if let LogicalPlan::Join(join) = &plan
        && is_lateral(&join.right)
        && let Some(right) = inputs.pop()
    {
        inputs.push(answered_within(right, answers)?);
    }
    rebuilt(plan, inputs, |expr| answered(expr, answers))
}

fn rebuilt(
    plan: LogicalPlan,
    inputs: Vec<LogicalPlan>,
    change: impl Fn(Expr) -> Result<Expr>,
) -> Result<LogicalPlan> {
    let names_columns = matches!(
        plan,
        LogicalPlan::Projection(_) | LogicalPlan::Aggregate(_) | LogicalPlan::Window(_)
    );
    let one = |expr: Expr| {
        let (relation, name) = expr.qualified_name();
        let expr = change(expr)?;
        let same = expr.qualified_name() == (relation.clone(), name.clone());
        Ok(match names_columns && !same {
            true => expr.alias_qualified(relation, name),
            false => expr,
        })
    };
    if let LogicalPlan::Distinct(Distinct::On(on)) = plan {
        let [input] = <[LogicalPlan; 1]>::try_from(inputs)
            .map_err(|_| DataFusionError::Plan("css lost the rows of a DISTINCT ON".into()))?;
        let keys = on.on_expr.into_iter().map(&change).collect::<Result<_>>()?;
        let shown = on.select_expr.into_iter().map(|expr| {
            let (relation, name) = expr.qualified_name();
            let expr = change(expr)?;
            let same = expr.qualified_name() == (relation.clone(), name.clone());
            Ok(match same {
                true => expr,
                false => expr.alias_qualified(relation, name),
            })
        });
        let shown = shown.collect::<Result<_>>()?;
        let mut order = on.sort_expr;
        for sort in order.iter_mut().flatten() {
            sort.expr = change(sort.expr.clone())?;
        }
        let on = DistinctOn::try_new(keys, shown, order, Arc::new(input))?;
        return Ok(LogicalPlan::Distinct(Distinct::On(on)));
    }
    let exprs = plan.expressions().into_iter().map(|expr| match expr {
        Expr::GroupingSet(sets) => {
            let each = |exprs: Vec<Expr>| exprs.into_iter().map(one).collect::<Result<Vec<_>>>();
            Ok(Expr::GroupingSet(match sets {
                GroupingSet::Rollup(exprs) => GroupingSet::Rollup(each(exprs)?),
                GroupingSet::Cube(exprs) => GroupingSet::Cube(each(exprs)?),
                GroupingSet::GroupingSets(sets) => GroupingSet::GroupingSets(
                    sets.into_iter().map(each).collect::<Result<Vec<_>>>()?,
                ),
            }))
        }
        expr => one(expr),
    });
    let exprs = exprs.collect::<Result<Vec<_>>>()?;
    plan.with_new_exprs(exprs, inputs)
}

fn answered(expr: Expr, answers: &[(Expr, Expr)]) -> Result<Expr> {
    let expr = expr.transform_down(|expr| {
        Ok(match answers.iter().find(|(call, _)| *call == expr) {
            Some((_, answer)) => Transformed::new(answer.clone(), true, TreeNodeRecursion::Jump),
            None => Transformed::no(expr),
        })
    })?;
    let subqueries = |subquery: datafusion::logical_expr::Subquery| match answered_within(
        LogicalPlan::Subquery(subquery),
        answers,
    )? {
        LogicalPlan::Subquery(subquery) => Ok(subquery),
        _ => plan_err!("css lost a subquery"),
    };
    let expr = expr.data.transform_down(|expr| {
        Ok(match expr {
            Expr::Exists(mut exists) => {
                exists.subquery = subqueries(exists.subquery)?;
                Transformed::yes(Expr::Exists(exists))
            }
            Expr::InSubquery(mut among) => {
                among.subquery = subqueries(among.subquery)?;
                Transformed::yes(Expr::InSubquery(among))
            }
            Expr::SetComparison(mut compared) => {
                compared.subquery = subqueries(compared.subquery)?;
                Transformed::yes(Expr::SetComparison(compared))
            }
            Expr::ScalarSubquery(subquery) => {
                Transformed::yes(Expr::ScalarSubquery(subqueries(subquery)?))
            }
            expr => Transformed::no(expr),
        })
    })?;
    Ok(expr.data)
}

fn answered_within(plan: LogicalPlan, answers: &[(Expr, Expr)]) -> Result<LogicalPlan> {
    let plan = plan.map_children(|child| answered_within(child, answers).map(Transformed::yes))?;
    let plan = plan
        .data
        .map_expressions(|expr| answered(expr, answers).map(Transformed::yes))?;
    let mut plan = plan.data;
    if let LogicalPlan::Subquery(subquery) = &mut plan {
        subquery.outer_ref_columns = subquery.subquery.all_out_ref_exprs();
    }
    Ok(plan)
}

fn restored(plan: LogicalPlan, before: &DFSchema) -> Result<LogicalPlan> {
    if plan.schema().fields().len() == before.fields().len() {
        return Ok(plan);
    }
    let plan = Projection::try_new(columns(before), Arc::new(plan))?;
    Ok(LogicalPlan::Projection(plan))
}

fn columns(schema: &DFSchema) -> Vec<Expr> {
    schema
        .iter()
        .map(|field| Expr::Column(Column::from(field)))
        .collect()
}

pub(crate) fn apart(plan: LogicalPlan) -> Result<Transformed<LogicalPlan>> {
    let mut calls: Vec<Expr> = Vec::new();
    each_call(&plan, &mut |expr| {
        if !calls.contains(expr) {
            calls.push(expr.clone());
        }
        Ok(())
    })?;
    if calls.is_empty() {
        return Ok(Transformed::no(plan));
    }
    let mut names = Names::unused_in(&plan)?;
    let here = inputs(&plan);
    let mut inputs = here.clone();
    let mut answers = Vec::new();
    for written in calls {
        let call = Call::read(&written)?;
        let target = resolve(&here, &call, false, &names.prefix)?;
        let (PageOf::Row(path), Some(selector)) = (target.page, text(&call.selector)) else {
            return plan_err!("css({call}) lost the dom rows it tests");
        };
        let input = &mut inputs[target.input];
        let (exposed, answer) = expose(input, &path, Extra::Matches(selector), &names.next())?;
        *input = exposed;
        answers.push((written, Expr::Column(answer)));
    }
    let before = Arc::clone(plan.schema());
    let plan = replaced(plan, inputs, &answers)?;
    restored(plan, &before).map(Transformed::yes)
}
