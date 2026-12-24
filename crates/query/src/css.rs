mod computed;
mod page;
mod target;

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use datafusion::arrow::datatypes::DataType;
use datafusion::catalog::TableProvider;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{Column, DFSchema, DataFusionError, Result, plan_err};
use datafusion::config::ConfigOptions;
use datafusion::datasource::provider_as_source;
use datafusion::execution::memory_pool::MemoryPool;
use datafusion::logical_expr::simplify::SimplifyContext;
use datafusion::logical_expr::utils::split_conjunction;
use datafusion::logical_expr::{
    ColumnarValue, Expr, JoinType, LogicalPlan, LogicalPlanBuilder, Projection, ScalarFunctionArgs,
    ScalarUDF, ScalarUDFImpl, Signature, TableSource, Volatility, cast, lit, when,
};
use datafusion::optimizer::AnalyzerRule;
use datafusion::optimizer::simplify_expressions::ExprSimplifier;
use datafusion::prelude::col;

pub(crate) use page::{NodeRows, Page, Selector};
pub(crate) use target::strays;
use target::{Extra, Keys, Target, expose, has_columns, resolve};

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

#[derive(Clone)]
struct Call {
    node: Option<Expr>,
    selector: Expr,
}

impl Call {
    fn read(expr: &Expr) -> Result<Call> {
        let Expr::ScalarFunction(function) = expr else {
            return plan_err!("css is a function");
        };
        match function.args.as_slice() {
            [selector] => Ok(Call {
                node: None,
                selector: selector.clone(),
            }),
            [node, selector] => Ok(Call {
                node: Some(node.clone()),
                selector: selector.clone(),
            }),
            _ => plan_err!(
                "css takes a selector, or a node_index and a selector, as in css(d.node_index, 'h2')"
            ),
        }
    }

    fn with(&self, selector: &str) -> Expr {
        let node = self.node.iter().cloned();
        function().call(node.chain([lit(selector)]).collect())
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
    memory: Arc<dyn MemoryPool>,
}

impl CssRule {
    pub fn new(
        dom: Arc<dyn TableProvider>,
        captures: Arc<dyn TableProvider>,
        memory: Arc<dyn MemoryPool>,
    ) -> CssRule {
        CssRule {
            dom: provider_as_source(dom),
            captures: provider_as_source(captures),
            memory,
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
    inside: Option<Vec<LogicalPlan>>,
}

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
        let mut plan = plan;
        loop {
            let scopes = [outer, &[inputs(&plan)]].concat();
            plan = plan
                .map_subqueries(|subquery| self.plan(subquery, &scopes).map(Transformed::yes))?
                .data;
            let sites = self.sites(&plan)?;
            if sites.is_empty() {
                break;
            }
            plan = self.answer(plan, sites, outer)?;
        }
        if let LogicalPlan::Subquery(subquery) = &mut plan {
            subquery.outer_ref_columns = subquery.subquery.all_out_ref_exprs();
        }
        restored(plan, &before)
    }

    fn sites(&self, plan: &LogicalPlan) -> Result<Vec<Site>> {
        let mut sites: Vec<Site> = Vec::new();
        let inputs = inputs(plan);
        let mut found = |written: &Expr, inside: Option<&LogicalPlan>| -> Result<()> {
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
                Some(node) if inside.is_some() => {
                    let node = from_inside(node.clone())?;
                    outside && inputs.iter().any(|input| has_columns(input, &node))
                }
                _ => inside.is_none() && !outside,
            };
            if here && !nested && !sites.iter().any(|site| site.written == *written) {
                sites.push(Site {
                    written: written.clone(),
                    call,
                    inside: inside.map(crate::css::inputs),
                });
            }
            Ok(())
        };
        for expr in plan.expressions() {
            let ours =
                matches!(&expr, Expr::Alias(alias) if alias.name.starts_with(&self.names.prefix));
            if ours {
                continue;
            }
            each(&expr, &mut |expr| match is_call(expr) {
                true => found(expr, None),
                false => Ok(()),
            })?;
        }
        let mut within = |plan: &LogicalPlan| {
            plan.apply_with_subqueries(|plan| {
                each_call(plan, &mut |expr| found(expr, Some(plan)))?;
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

    fn answer(
        &mut self,
        plan: LogicalPlan,
        sites: Vec<Site>,
        outer: Scopes,
    ) -> Result<LogicalPlan> {
        let here = inputs(&plan);
        let mut inputs = here.clone();
        let mut answers = Vec::new();
        let mut joined = Vec::new();
        for mut site in sites {
            site.call.selector = self.simplified(site.call.selector)?;
            let node = site.call.node.clone().map(from_inside).transpose()?;
            let target = resolve(&here, node, &site.call, &self.names.prefix)?;
            let selector = match text(&site.call.selector) {
                Some(selector) => selector,
                None => {
                    let scopes = Sources::new(&site, &here, outer);
                    let known = scopes.possible(&site.call.selector);
                    let matched_first = site.inside.is_none()
                        && is_from_outside(&site.call.selector)
                        && is_required(&plan, &site.written);
                    if let Some(known) = known
                        .as_ref()
                        .filter(|known| !matched_first || known.is_empty())
                    {
                        answers.push((site.written, one_of(&site.call, known)?));
                    } else {
                        joined.push((site, target, matched_first, known));
                    }
                    continue;
                }
            };
            page::selector(selector).map_err(DataFusionError::Plan)?;
            if let Target::Row { input, path } = &target {
                let name = self.names.next();
                let (exposed, answer) =
                    expose(&inputs[*input], path, Extra::Matches(selector), &name)?;
                inputs[*input] = exposed;
                answers.push((
                    site.written.clone(),
                    placed(&site, Expr::Column(answer), &inputs)?,
                ));
            } else {
                joined.push((site, target, false, None));
            }
        }
        let mut shown: Vec<((usize, Vec<usize>), Keys)> = Vec::new();
        let mut keyed = Vec::new();
        for (site, target, matched_first, known) in joined {
            let keys = match target {
                Target::Keys(keys) => *keys,
                Target::Row { input, path } => {
                    let row = (input, path);
                    match shown.iter().find(|(known, _)| *known == row) {
                        Some((_, keys)) => keys.clone(),
                        None => {
                            let mut key = |column| {
                                let name = self.names.next();
                                let extra = Extra::Column(column);
                                let (exposed, key) = expose(&inputs[input], &row.1, extra, &name)?;
                                inputs[input] = exposed;
                                Ok::<_, DataFusionError>(Expr::Column(key))
                            };
                            let keys = Keys {
                                input,
                                capture: key("capture_id")?,
                                node: key("node_index")?,
                            };
                            shown.push((row, keys.clone()));
                            keys
                        }
                    }
                }
            };
            keyed.push((site, keys, matched_first, known));
        }
        let mut listed: Vec<(Keys, Vec<Site>)> = Vec::new();
        for (site, keys, matched_first, known) in keyed {
            let name = self.names.next();
            let input = keys.input;
            if let Some(selector) = text(&site.call.selector) {
                let matched = self.matched(selector, &name)?;
                inputs[input] =
                    self.beside(&inputs[input], &keys, matched, &name, JoinType::Left)?;
                let found = self.column(&name, "capture").is_not_null();
                let answer = when(keys.known(), found).end()?;
                answers.push((site.written.clone(), placed(&site, answer, &inputs)?));
                continue;
            }
            let sources = Sources::new(&site, &here, outer);
            let selector = &site.call.selector;
            if !matched_first || known.is_none() && !sources.stay_the_same(selector) {
                match listed.iter_mut().find(|(known, _)| *known == keys) {
                    Some((_, sites)) => sites.push(site),
                    None => listed.push((keys, vec![site])),
                }
                continue;
            }
            let (pairs, wanted) = match &known {
                Some(known) => {
                    let wanted = cast(selector.clone(), DataType::Utf8);
                    (self.known_pairs(known, &name)?, wanted)
                }
                None => {
                    let every = sources.every(selector, &mut self.names)?;
                    let every = computed::gathered(every, &self.names)?;
                    let pairs = computed::pairs(self.rule, every, &self.names, &name)?;
                    (pairs, computed::checked(selector.clone()))
                }
            };
            inputs[input] = self.beside(&inputs[input], &keys, pairs, &name, JoinType::Inner)?;
            let matching = self.column(&name, "selector").eq(wanted);
            answers.push((site.written, matching));
        }
        for (keys, sites) in listed {
            let mut every: Option<LogicalPlanBuilder> = None;
            for site in &sites {
                let sources = Sources::new(site, &here, outer);
                let more = sources.every(&site.call.selector, &mut self.names)?;
                every = Some(match every {
                    Some(every) => every.union(more.build()?)?,
                    None => more,
                });
            }
            let every = every.unwrap_or_else(|| LogicalPlanBuilder::empty(false));
            let every = computed::gathered(every, &self.names)?;
            let (name, every_name) = (self.names.next(), self.names.next());
            let pairs = computed::pairs(self.rule, every.clone(), &self.names, &name)?;
            let lists = computed::lists(pairs, &self.names, &name)?;
            let input = &mut inputs[keys.input];
            let joined = self.beside(input, &keys, lists, &name, JoinType::Left)?;
            *input = LogicalPlanBuilder::from(every)
                .alias(every_name.as_str())?
                .cross_join(joined)?
                .build()?;
            for site in sites {
                let every = placed(&site, self.column(&every_name, "every"), &inputs)?;
                let selectors = placed(&site, self.column(&name, "selectors"), &inputs)?;
                let known = placed(&site, keys.known(), &inputs)?;
                let among = computed::among(every, selectors, site.call.selector.clone());
                answers.push((site.written, when(known, among).end()?));
            }
        }
        replaced(plan, inputs, &answers)
    }

    fn column(&self, relation: &str, what: &str) -> Expr {
        Expr::Column(Column::new(Some(relation), self.names.of(what)))
    }

    fn beside(
        &self,
        input: &LogicalPlan,
        keys: &Keys,
        found: LogicalPlan,
        name: &str,
        join: JoinType,
    ) -> Result<LogicalPlan> {
        let on = (
            vec![keys.capture.clone(), keys.node.clone()],
            vec![self.column(name, "capture"), self.column(name, "node")],
        );
        LogicalPlanBuilder::from(input.clone())
            .join_with_expr_keys(found, join, on, None)?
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

    fn matched(&self, selector: &str, name: &str) -> Result<LogicalPlan> {
        page::selector(selector).map_err(DataFusionError::Plan)?;
        let dom = LogicalPlanBuilder::scan("dom", Arc::clone(&self.rule.dom), None)?.build()?;
        let (dom, matches) = expose(&dom, &[], Extra::Matches(selector), name)?;
        LogicalPlanBuilder::from(dom)
            .filter(Expr::Column(matches))?
            .project([
                col("dom.capture_id").alias(self.names.of("capture")),
                col("dom.node_index").alias(self.names.of("node")),
            ])?
            .alias(name)?
            .build()
    }

    fn known_pairs(&self, known: &[String], name: &str) -> Result<LogicalPlan> {
        let mut parts = known.iter().enumerate().map(|(at, selector)| {
            LogicalPlanBuilder::from(self.matched(selector, &format!("{name}_{at}"))?).project([
                col(self.names.of("capture")),
                col(self.names.of("node")),
                lit(selector.as_str()).alias(self.names.of("selector")),
            ])
        });
        let Some(first) = parts.next() else {
            return plan_err!("css was given no selector");
        };
        let mut pairs = first?;
        for part in parts {
            pairs = pairs.union(part?.build()?)?;
        }
        pairs.alias(name)?.build()
    }
}

use computed::Sources;

fn one_of(call: &Call, known: &[String]) -> Result<Expr> {
    let mut known = known.iter();
    let Some(first) = known.next() else {
        return Ok(lit(datafusion::common::ScalarValue::Boolean(None)));
    };
    let is = |selector: &str| call.selector.clone().eq(lit(selector));
    let mut answer = when(is(first), call.with(first));
    for selector in known {
        answer = answer.when(is(selector), call.with(selector));
    }
    answer.end()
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
    if site.inside.is_none() {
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
    let names_columns = matches!(
        plan,
        LogicalPlan::Projection(_) | LogicalPlan::Aggregate(_) | LogicalPlan::Window(_)
    );
    let exprs = plan
        .expressions()
        .into_iter()
        .map(|expr| {
            let (relation, name) = expr.qualified_name();
            let expr = answered(expr, answers)?;
            let same = expr.qualified_name() == (relation.clone(), name.clone());
            Ok(match names_columns && !same {
                true => expr.alias_qualified(relation, name),
                false => expr,
            })
        })
        .collect::<Result<Vec<_>>>()?;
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
