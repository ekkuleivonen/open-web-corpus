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
    ColumnarValue, Expr, GroupingSet, JoinType, LogicalPlan, LogicalPlanBuilder, Projection,
    ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, TableSource, Volatility, cast, lit,
    when,
};
use datafusion::optimizer::AnalyzerRule;
use datafusion::optimizer::simplify_expressions::ExprSimplifier;
use datafusion::prelude::col;

use known::known;
use live::Pages;
pub(crate) use page::{NodeRows, Page, Selector, no_format};
pub(crate) use target::strays;
use target::{Extra, Keys, Target, expose, first_shown, has_columns, resolve};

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
        let plan = rewrite.plan(plan, &[])?;
        plan.apply_with_subqueries(|plan| {
            each_call(plan, &mut |expr| {
                let call = Call::read(expr)?;
                if text(&call.selector).is_none() || is_from_outside(expr) {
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
                plan.map_children(|child| self.plan(child, outer).map(Transformed::yes))?
                    .data
            }
        };
        let before = Arc::clone(plan.schema());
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
        restored(plan, &before)
    }

    fn linked(&mut self, plan: LogicalPlan, outer: Scopes) -> Result<LogicalPlan> {
        let LogicalPlan::Filter(filter) = &plan else {
            return Ok(plan);
        };
        let mut input = filter.input.as_ref().clone();
        let mut answers = Vec::new();
        for expr in split_conjunction(&filter.predicate) {
            if !is_call(expr) {
                continue;
            }
            let mut call = Call::read(expr)?;
            let selector = &call.selector;
            if !is_from_outside(selector)
                || !selector.column_refs().is_empty()
                || call.node.as_ref().is_some_and(is_from_outside)
            {
                continue;
            }
            let inside = from_inside(selector.clone())?;
            let mut sources = outer.iter().rev().flatten();
            let Some(source) = sources.find(|source| has_columns(source, &inside)) else {
                continue;
            };
            let (source, inside) = match &inside {
                Expr::Column(column) => {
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
        let near = inputs(&plan);
        let write_out = |expr: Expr| {
            if !is_call(&expr) {
                return Ok(Transformed::no(expr));
            }
            let mut call = Call::read(&expr)?;
            call.selector = self.simplified(call.selector)?;
            let Some(mut known) = known(&call.selector, &near, outer) else {
                return Ok(Transformed::no(expr));
            };
            if call.may_be_unusable {
                let usable = |selector: &String| page::selector(selector).is_ok();
                known.selectors.retain(usable);
            }
            for selector in &known.selectors {
                if let Err(error) = page::selector(selector) {
                    return match known.all_used {
                        true => plan_err!("{error}"),
                        false => Ok(Transformed::no(expr)),
                    };
                }
            }
            let answer = match text(&call.selector) {
                Some(selector) => call.with(selector),
                None if known.selectors.len() > MOST_KNOWN => return Ok(Transformed::no(expr)),
                None => one_of(&call, &known.selectors),
            };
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
            let outside = call.node.as_ref().is_some_and(is_from_outside);
            let here = match &call.node {
                Some(node) if within => {
                    let node = from_inside(node.clone())?;
                    outside && inputs.iter().any(|input| has_columns(input, &node))
                }
                _ => !within && !outside,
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
            let node = site.call.node.clone().map(from_inside).transpose()?;
            let target = resolve(&here, node, &site.call, &self.names.prefix)?;
            match (&target, text(&site.call.selector)) {
                (Target::Row { input, path }, Some(selector)) => {
                    let extra = Extra::Matches(selector);
                    let (exposed, answer) =
                        expose(&inputs[*input], path, extra, &self.names.next())?;
                    inputs[*input] = exposed;
                    answers.push((site, Expr::Column(answer)));
                }
                _ => elsewhere.push((site, target)),
            }
        }
        let mut shown = Vec::new();
        for (site, target) in elsewhere {
            let keys = match target {
                Target::Keys(keys) => *keys,
                Target::Row { input, path } => {
                    let mut key = |column| {
                        let name = self.names.next();
                        let extra = Extra::Column(column);
                        let (exposed, key) = expose(&inputs[input], &path, extra, &name)?;
                        inputs[input] = exposed;
                        Ok::<_, DataFusionError>(Expr::Column(key))
                    };
                    Keys {
                        input,
                        capture: key("capture_id")?,
                        node: key("node_index")?,
                        in_the_corpus: true,
                    }
                }
            };
            shown.push((site, keys));
        }
        let mut pages: Vec<(usize, Expr, Expr)> = Vec::new();
        for (site, mut keys) in shown {
            let input = &mut inputs[keys.input];
            let name = self.names.next();
            let Some(selector) = text(&site.call.selector) else {
                let known = pages
                    .iter()
                    .find(|(at, capture, _)| *at == keys.input && *capture == keys.capture);
                let page = match known {
                    Some((_, _, page)) => page.clone(),
                    None => {
                        let read = self.rule.pages.read(self.rule, &self.names, &name)?;
                        *input = self.beside(input, read, &name, &[("capture", &keys.capture)])?;
                        let page = self.column(&name, "page");
                        pages.push((keys.input, keys.capture, page.clone()));
                        page
                    }
                };
                let (page, node) = (
                    placed(&site, page, &inputs)?,
                    placed(&site, keys.node, &inputs)?,
                );
                let selector = site.call.selector.clone();
                let unusable = site.call.may_be_unusable;
                answers.push((
                    site,
                    self.rule.pages.matches(page, node, selector, unusable),
                ));
                continue;
            };
            if !matches!(keys.node, Expr::Column(_)) {
                let node = self.names.next();
                let mut exprs = columns(input.schema());
                exprs.push(cast(keys.node, DataType::Int64).alias(node.as_str()));
                *input = LogicalPlanBuilder::from(input.clone())
                    .project(exprs)?
                    .build()?;
                keys.node = Expr::Column(Column::from_name(node));
            }
            let only_matches = keys.in_the_corpus || is_required(&plan, &site.written);
            let read = self.lookup(selector, only_matches, &name)?;
            let on = [("capture", &keys.capture), ("node", &keys.node)];
            *input = self.beside(input, read, &name, &on)?;
            let answer = match only_matches {
                true => {
                    let known = keys.capture.is_not_null().and(keys.node.is_not_null());
                    when(known, self.column(&name, "capture").is_not_null()).end()?
                }
                false => self.column(&name, "matches"),
            };
            answers.push((site, answer));
        }
        let answers = answers
            .into_iter()
            .map(|(site, answer)| {
                let answer = match text(&site.call.selector) {
                    Some(_) => placed(&site, answer, &inputs)?,
                    None => answer,
                };
                Ok((site.written, answer))
            })
            .collect::<Result<Vec<_>>>()?;
        replaced(plan, inputs, &answers)
    }

    fn column(&self, relation: &str, what: &str) -> Expr {
        Expr::Column(Column::new(Some(relation), self.names.of(what)))
    }

    fn beside(
        &self,
        input: &LogicalPlan,
        read: LogicalPlan,
        name: &str,
        on: &[(&str, &Expr)],
    ) -> Result<LogicalPlan> {
        let on = on
            .iter()
            .map(|(what, key)| ((*key).clone(), self.column(name, what)))
            .unzip();
        LogicalPlanBuilder::from(input.clone())
            .join_with_expr_keys(read, JoinType::Left, on, None)?
            .build()
    }

    fn simplified(&self, selector: Expr) -> Result<Expr> {
        let config = Arc::new(self.config.clone());
        let context = SimplifyContext::builder()
            .with_config_options(config)
            .build();
        if !selector.column_refs().is_empty() || is_from_outside(&selector) {
            return Ok(selector);
        }
        ExprSimplifier::new(context).simplify(selector)
    }

    fn lookup(&self, selector: &str, only_matches: bool, name: &str) -> Result<LogicalPlan> {
        let dom = LogicalPlanBuilder::scan("dom", Arc::clone(&self.rule.dom), None)?.build()?;
        let (dom, matches) = expose(&dom, &[], Extra::Matches(selector), name)?;
        let matches = Expr::Column(matches);
        let keys = [
            col("dom.capture_id").alias(self.names.of("capture")),
            col("dom.node_index").alias(self.names.of("node")),
        ];
        let read = match only_matches {
            true => LogicalPlanBuilder::from(dom)
                .filter(matches)?
                .project(keys)?,
            false => {
                let matches = matches.alias(self.names.of("matches"));
                LogicalPlanBuilder::from(dom).project(keys.into_iter().chain([matches]))?
            }
        };
        read.alias(name)?.build()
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
            && !exprs.any(|expr| expr.is_volatile() || is_from_outside(&expr));
        Ok(TreeNodeRecursion::Continue)
    })?;
    Ok(same)
}

fn is_required(plan: &LogicalPlan, call: &Expr) -> bool {
    matches!(plan, LogicalPlan::Filter(filter) if split_conjunction(&filter.predicate).contains(&call))
}

fn is_from_outside(expr: &Expr) -> bool {
    expr.contains_outer()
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

fn placed(site: &Site, expr: Expr, inputs: &[LogicalPlan]) -> Result<Expr> {
    if !site.within {
        return Ok(expr);
    }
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
        let target = resolve(&here, call.node.clone(), &call, &names.prefix)?;
        let (Target::Row { input, path }, Some(selector)) = (target, text(&call.selector)) else {
            return plan_err!("css({call}) lost the dom rows it tests");
        };
        let name = names.next();
        let (exposed, answer) = expose(&inputs[input], &path, Extra::Matches(selector), &name)?;
        inputs[input] = exposed;
        answers.push((written, Expr::Column(answer)));
    }
    let before = Arc::clone(plan.schema());
    let plan = replaced(plan, inputs, &answers)?;
    restored(plan, &before).map(Transformed::yes)
}
