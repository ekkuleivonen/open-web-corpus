use std::collections::BTreeSet;
use std::sync::Arc;

use datafusion::catalog::TableProvider;
use datafusion::common::tree_node::{TreeNode, TreeNodeRecursion};
use datafusion::common::{Column, DFSchema, DataFusionError, Result, plan_err};
use datafusion::datasource::{provider_as_source, source_as_provider};
use datafusion::logical_expr::{
    Distinct, Expr, Join, JoinType, LogicalPlan, Projection, SubqueryAlias, TableScan, lit,
};

use super::{Call, Names, columns, each_call, function, inputs, page};
use crate::dom::DomTable;

pub(super) struct Target {
    pub input: usize,
    pub page: PageOf,
    pub node: Option<Column>,
}

pub(super) enum PageOf {
    Row(Vec<usize>),
    Capture(Column),
}

pub(super) fn node_columns(node: &Expr, outside: bool) -> Vec<Column> {
    let mut columns = BTreeSet::new();
    let _ = node.apply(|expr| {
        match expr {
            Expr::Column(column) if !outside => columns.insert(column.clone()),
            Expr::OuterReferenceColumn(_, column) if outside => columns.insert(column.clone()),
            _ => false,
        };
        Ok(TreeNodeRecursion::Continue)
    });
    let named = |column: &Column| column.name == "node_index";
    if columns.iter().any(named) {
        columns.retain(named);
    }
    columns.into_iter().collect()
}

pub(super) fn is_outside(node: &Expr) -> bool {
    let named = |outside| {
        let mut columns = node_columns(node, outside).into_iter();
        columns.any(|column| column.name == "node_index")
    };
    match (named(true), named(false)) {
        (outside, inside) if outside != inside => outside,
        _ => node.contains_outer() && node.column_refs().is_empty(),
    }
}

pub(super) fn has_columns(plan: &LogicalPlan, expr: &Expr) -> bool {
    let mut columns = expr.column_refs().into_iter();
    columns.all(|column| plan.schema().has_column(column))
}

type Place = (usize, usize);

pub(super) fn find(inputs: &[LogicalPlan], column: &Column) -> Option<Place> {
    let mut plans = inputs.iter().enumerate();
    plans.find_map(|(input, plan)| Some((input, plan.schema().maybe_index_of_column(column)?)))
}

pub(super) fn resolve(
    inputs: &[LogicalPlan],
    call: &Call,
    outside: bool,
    ours: &str,
) -> Result<Target> {
    let unclear = || {
        DataFusionError::Plan(format!(
            "css({call}) could test more than one node; name one, as in css(d.node_index, {call})"
        ))
    };
    let nameless = || {
        DataFusionError::Plan(format!(
            "css({call}) needs the capture_id and node_index of the node it tests, and these rows do not have both"
        ))
    };
    let column = |(input, at): Place| Column::from(inputs[input].schema().qualified_field(at));
    let named = match &call.node {
        Some(node) => node_columns(node, outside),
        None => match only_node(inputs, ours) {
            Ok(Some(Shown::Column(input, at))) => vec![column((input, at))],
            Ok(Some(Shown::Row(input, path))) => {
                return Ok(Target {
                    input,
                    page: PageOf::Row(path),
                    node: None,
                });
            }
            Ok(None) => return Err(nameless()),
            Err(Unclear) => return Err(unclear()),
        },
    };
    let places = named.iter().map(|column| find(inputs, column));
    let places = places.collect::<Option<Vec<_>>>().ok_or_else(nameless)?;
    let node = match &call.node {
        Some(Expr::Column(_) | Expr::OuterReferenceColumn(..)) | None => named.first().cloned(),
        Some(_) => None,
    };
    let item = |(input, at): Place| (input, item_of(&inputs[input], at));
    let items: Vec<_> = places.iter().map(|&place| item(place)).collect();
    let captures: Vec<Place> = inputs
        .iter()
        .enumerate()
        .flat_map(|(input, plan)| shown(plan, "capture_id").map(move |at| (input, at)))
        .collect();
    let mut beside = captures.clone();
    beside.retain(|&place| items.contains(&item(place)));
    if beside.len() > 1 {
        let relations: Vec<_> = named.iter().map(|column| &column.relation).collect();
        beside.retain(|&place| relations.contains(&&column(place).relation));
        if beside.len() != 1 {
            return Err(unclear());
        }
    }
    let read = match (&node, places.as_slice()) {
        (Some(_), &[(input, at)]) => origin(&inputs[input], at)
            .filter(|origin| origin.is("dom", "node_index"))
            .map(|origin| (input, origin.path)),
        _ => None,
    };
    if let Some((input, path)) = read {
        let same = beside.first().is_none_or(|&(at_input, at)| {
            let capture = origin(&inputs[at_input], at);
            at_input == input
                && capture.is_some_and(|key| key.is("dom", "capture_id") && key.path == path)
        });
        if same {
            return Ok(Target {
                input,
                page: PageOf::Row(path),
                node,
            });
        }
    }
    let capture = match (beside.as_slice(), captures.as_slice()) {
        ([one], _) | ([], [one]) => *one,
        ([], []) => return Err(nameless()),
        _ => return Err(unclear()),
    };
    Ok(Target {
        input: capture.0,
        page: PageOf::Capture(column(capture)),
        node,
    })
}

enum Shown {
    Column(usize, usize),
    Row(usize, Vec<usize>),
}

struct Unclear;

fn only_node(inputs: &[LogicalPlan], ours: &str) -> std::result::Result<Option<Shown>, Unclear> {
    let (mut of_dom, mut hidden, mut others) = (Vec::new(), Vec::new(), Vec::new());
    for (input, plan) in inputs.iter().enumerate() {
        for (item, reads) in items(plan, ours) {
            let nodes: Vec<usize> = shown(plan, "node_index")
                .filter(|&at| item_of(plan, at) == item)
                .collect();
            if nodes.is_empty() {
                hidden.extend(reads.into_iter().map(|path| Shown::Row(input, path)));
                continue;
            }
            let from_dom = |&at: &usize| shows_a_dom_node(plan, at);
            let kind = match reads.is_empty() && !nodes.iter().any(from_dom) {
                true => &mut others,
                false => &mut of_dom,
            };
            kind.extend(nodes.into_iter().map(|at| Shown::Column(input, at)));
        }
    }
    let found = [of_dom, hidden, others]
        .into_iter()
        .find(|nodes| !nodes.is_empty());
    let mut found = found.unwrap_or_default();
    match found.len() {
        0 | 1 => Ok(found.pop()),
        _ => Err(Unclear),
    }
}

fn shows_a_dom_node(plan: &LogicalPlan, at: usize) -> bool {
    match first_shown(plan, at) {
        (LogicalPlan::TableScan(scan), _) => corpus_table(scan) == Some("dom"),
        (LogicalPlan::Union(union), at) => {
            let mut inputs = union.inputs.iter();
            inputs.all(|input| shows_a_dom_node(input, at))
        }
        _ => false,
    }
}

pub(super) fn joins_items(plan: &LogicalPlan) -> bool {
    match plan {
        LogicalPlan::Join(_) => true,
        LogicalPlan::SubqueryAlias(_) => false,
        plan => keeps_rows(plan),
    }
}

fn items(plan: &LogicalPlan, ours: &str) -> Vec<(Vec<usize>, Vec<Vec<usize>>)> {
    if !joins_items(plan) {
        return match plan {
            LogicalPlan::SubqueryAlias(alias) if alias.alias.table().starts_with(ours) => vec![],
            plan => vec![(Vec::new(), dom_reads(plan, ours))],
        };
    }
    let inputs = match plan {
        LogicalPlan::Join(join) => sides(join),
        _ => &[0],
    };
    let under = |input: usize| {
        let items = items(plan.inputs()[input], ours).into_iter();
        items.map(move |(mut item, mut reads)| {
            item.insert(0, input);
            reads.iter_mut().for_each(|path| path.insert(0, input));
            (item, reads)
        })
    };
    inputs.iter().flat_map(|&input| under(input)).collect()
}

fn item_of(plan: &LogicalPlan, at: usize) -> Vec<usize> {
    match below(plan, at) {
        Some((input, at)) if joins_items(plan) => {
            let mut item = item_of(plan.inputs()[input], at);
            item.insert(0, input);
            item
        }
        _ => Vec::new(),
    }
}

fn shown<'a>(plan: &'a LogicalPlan, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    let fields = plan.schema().fields().iter().enumerate();
    fields
        .filter(move |(_, field)| field.name() == name)
        .map(|(at, _)| at)
}

struct Origin {
    path: Vec<usize>,
    table: String,
    column: String,
}

impl Origin {
    fn is(&self, table: &str, column: &str) -> bool {
        self.table == table && self.column == column
    }
}

fn corpus_table(scan: &TableScan) -> Option<&str> {
    let ours = |schema| schema == "public";
    let name = &scan.table_name;
    name.schema().is_none_or(ours).then(|| name.table())
}

pub(super) fn keeps_rows(plan: &LogicalPlan) -> bool {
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

pub(super) fn first_shown(plan: &LogicalPlan, at: usize) -> (&LogicalPlan, usize) {
    let column = |exprs: &[Expr], input: &LogicalPlan| match exprs.get(at)?.clone().unalias() {
        Expr::Column(column) => Some((0, input.schema().maybe_index_of_column(&column)?)),
        _ => None,
    };
    let within = match plan {
        LogicalPlan::Aggregate(aggregate) => column(&aggregate.group_expr, &aggregate.input),
        LogicalPlan::Distinct(Distinct::On(on)) => column(&on.select_expr, &on.input),
        LogicalPlan::Distinct(Distinct::All(_)) => Some((0, at)),
        plan => below(plan, at),
    };
    match within {
        Some((input, at)) => first_shown(plan.inputs()[input], at),
        None => (plan, at),
    }
}

pub(super) fn below(plan: &LogicalPlan, at: usize) -> Option<(usize, usize)> {
    let (input, at) = match plan {
        LogicalPlan::Projection(projection) => {
            let Expr::Column(column) = projection.expr.get(at)?.clone().unalias() else {
                return None;
            };
            (0, projection.input.schema().maybe_index_of_column(&column)?)
        }
        LogicalPlan::Join(join) => {
            let left = join.left.schema().fields().len();
            match sides(join) {
                [0, 1] if at >= left => (1, at - left),
                [side, ..] => (*side, at),
                [] => return None,
            }
        }
        plan if keeps_rows(plan) => (0, at),
        _ => return None,
    };
    let fields = plan.inputs().get(input)?.schema().fields().len();
    (at < fields).then_some((input, at))
}

fn origin(plan: &LogicalPlan, at: usize) -> Option<Origin> {
    if let LogicalPlan::TableScan(scan) = plan {
        return Some(Origin {
            path: Vec::new(),
            table: corpus_table(scan)?.to_owned(),
            column: scan.projected_schema.field(at).name().clone(),
        });
    }
    let (input, at) = below(plan, at)?;
    let mut origin = origin(plan.inputs()[input], at)?;
    origin.path.insert(0, input);
    Some(origin)
}

fn dom_reads(plan: &LogicalPlan, ours: &str) -> Vec<Vec<usize>> {
    let inputs: &[usize] = match plan {
        LogicalPlan::TableScan(scan) if corpus_table(scan) == Some("dom") => {
            return vec![Vec::new()];
        }
        LogicalPlan::SubqueryAlias(alias) if alias.alias.table().starts_with(ours) => &[],
        LogicalPlan::Projection(_) => &[0],
        LogicalPlan::Join(join) => sides(join),
        plan if keeps_rows(plan) => &[0],
        _ => &[],
    };
    let reads = inputs.iter().flat_map(|&input| {
        let reads = dom_reads(plan.inputs()[input], ours);
        reads.into_iter().map(move |mut path| {
            path.insert(0, input);
            path
        })
    });
    reads.collect()
}

fn from_the_corpus(plan: &LogicalPlan, at: usize) -> bool {
    match first_shown(plan, at) {
        (LogicalPlan::TableScan(scan), at) => {
            corpus_table(scan).is_some() && scan.projected_schema.field(at).name() == "capture_id"
        }
        (LogicalPlan::Union(union), at) => {
            union.inputs.iter().all(|input| from_the_corpus(input, at))
        }
        _ => false,
    }
}

pub(crate) fn strays(plan: &LogicalPlan) -> Result<bool> {
    let ours = Names::unused_in(plan)?.prefix;
    let mut strays = false;
    plan.apply_with_subqueries(|plan| {
        let inputs = inputs(plan);
        each_call(plan, &mut |expr| {
            let call = Call::read(expr)?;
            strays |= expr.contains_outer();
            if let Ok(target) = resolve(&inputs, &call, false, &ours)
                && let PageOf::Capture(capture) = &target.page
            {
                let place = find(&inputs, capture);
                strays |= !place.is_some_and(|(input, at)| from_the_corpus(&inputs[input], at));
            }
            Ok(())
        })?;
        Ok(TreeNodeRecursion::Continue)
    })?;
    Ok(strays)
}

#[derive(Clone, Copy)]
pub(super) enum Extra<'a> {
    Matches(&'a str),
    Column(&'static str),
}

pub(super) fn expose(
    plan: &LogicalPlan,
    path: &[usize],
    extra: Extra,
    name: &str,
) -> Result<(LogicalPlan, Column)> {
    if let LogicalPlan::TableScan(scan) = plan {
        let answer = Column::new(Some(scan.table_name.clone()), name);
        return Ok((read_with(scan, extra, name)?, answer));
    }
    let (input, path) = match (path.split_first(), plan) {
        (Some((&input, path)), _) => (input, path),
        (None, LogicalPlan::Projection(_)) => (0, path),
        (None, _) => return plan_err!("css lost the dom rows it tests"),
    };
    let mut inputs = inputs(plan);
    let (exposed, answer) = expose(&inputs[input], path, extra, name)?;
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

fn read_with(scan: &TableScan, extra: Extra, name: &str) -> Result<LogicalPlan> {
    let provider = source_as_provider(&scan.source)?;
    if let Extra::Matches(selector) = extra
        && let Some(dom) = provider.downcast_ref::<DomTable>()
    {
        let selector = page::selector(selector).map_err(DataFusionError::Plan)?;
        let dom = Arc::new(dom.with_selector(name, selector));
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
        return Ok(LogicalPlan::TableScan(scan));
    }
    let table = Some(scan.table_name.clone());
    let column = |name: &str| Expr::Column(Column::new(table.clone(), name));
    let added = match extra {
        Extra::Matches(selector) => function().call(vec![column("node_index"), lit(selector)]),
        Extra::Column(name) => column(name),
    };
    let mut exprs = columns(&scan.projected_schema);
    exprs.push(added.alias_qualified(table.clone(), name));
    let scan = Arc::new(LogicalPlan::TableScan(scan.clone()));
    Ok(LogicalPlan::Projection(Projection::try_new(exprs, scan)?))
}
