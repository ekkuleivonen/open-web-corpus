use std::sync::Arc;

use datafusion::catalog::TableProvider;
use datafusion::common::tree_node::TreeNodeRecursion;
use datafusion::common::{Column, DFSchema, DataFusionError, Result, plan_err};
use datafusion::datasource::{provider_as_source, source_as_provider};
use datafusion::logical_expr::{
    Distinct, Expr, Join, JoinType, LogicalPlan, Projection, SubqueryAlias, TableScan, lit,
};

use super::{Call, columns, each_call, function, inputs, is_from_outside, page};
use crate::dom::DomTable;

pub(super) enum Target {
    Row { input: usize, path: Vec<usize> },
    Keys(Box<Keys>),
}

pub(super) struct Keys {
    pub input: usize,
    pub capture: Expr,
    pub node: Expr,
    pub in_the_corpus: bool,
}

pub(super) fn has_columns(plan: &LogicalPlan, expr: &Expr) -> bool {
    let mut columns = expr.column_refs().into_iter();
    columns.all(|column| plan.schema().has_column(column))
}

pub(super) fn resolve(
    inputs: &[LogicalPlan],
    node: Option<Expr>,
    call: &Call,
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
    let (input, node) = match node {
        Some(node) if node.column_refs().is_empty() => {
            let shows = |input: &LogicalPlan| named(input, "capture_id").next().is_some();
            (inputs.iter().position(shows).ok_or_else(nameless)?, node)
        }
        Some(node) => {
            let input = inputs.iter().position(|input| has_columns(input, &node));
            (input.ok_or_else(nameless)?, node)
        }
        None => match only_node(inputs, ours) {
            Ok(Some(Shown::Column(input, at))) => {
                let column = Column::from(inputs[input].schema().qualified_field(at));
                (input, Expr::Column(column))
            }
            Ok(Some(Shown::Row(input, path))) => return Ok(Target::Row { input, path }),
            Ok(None) => return Err(nameless()),
            Err(Unclear) => return Err(unclear()),
        },
    };
    let plan = &inputs[input];
    let schema = plan.schema();
    let read = match &node {
        Expr::Column(column) => schema
            .maybe_index_of_column(column)
            .and_then(|at| origin(plan, at))
            .filter(|origin| origin.is("dom", "node_index")),
        _ => None,
    };
    let relation = node.column_refs().into_iter().next();
    let relation = relation.and_then(|column| column.relation.clone());
    let captures: Vec<usize> = named(plan, "capture_id").collect();
    let beside = |at: &&usize| schema.qualified_field(**at).0 == relation.as_ref();
    let capture = match (captures.iter().find(beside), captures.as_slice()) {
        (Some(at), _) | (None, [at]) => Some(*at),
        _ => None,
    };
    let same_row = |read: &Origin| {
        capture.is_none_or(|at| {
            origin(plan, at).is_some_and(|key| key.is("dom", "capture_id") && key.path == read.path)
        })
    };
    if let Some(read) = read.filter(same_row) {
        return Ok(Target::Row {
            input,
            path: read.path,
        });
    }
    let capture = capture.ok_or_else(nameless)?;
    let node_at = match &node {
        Expr::Column(column) => schema.maybe_index_of_column(column),
        _ => None,
    };
    let in_the_corpus = node_at
        .is_some_and(|at| in_the_corpus(plan, &[(capture, "capture_id"), (at, "node_index")]));
    Ok(Target::Keys(Box::new(Keys {
        input,
        capture: Expr::Column(Column::from(schema.qualified_field(capture))),
        node,
        in_the_corpus,
    })))
}

enum Shown {
    Column(usize, usize),
    Row(usize, Vec<usize>),
}

struct Unclear;

fn only_node(inputs: &[LogicalPlan], ours: &str) -> std::result::Result<Option<Shown>, Unclear> {
    let (mut shown, mut hidden, mut others) = (Vec::new(), Vec::new(), Vec::new());
    for (input, plan) in inputs.iter().enumerate() {
        for (item, reads) in items(plan, ours) {
            let mut nodes = named(plan, "node_index")
                .filter(|&at| item_of(plan, at) == item)
                .map(|at| Shown::Column(input, at))
                .peekable();
            if nodes.peek().is_none() {
                hidden.extend(reads.into_iter().map(|path| Shown::Row(input, path)));
            } else if reads.is_empty() {
                others.extend(nodes);
            } else {
                shown.extend(nodes);
            }
        }
    }
    let found = [shown, hidden, others]
        .into_iter()
        .find(|nodes| !nodes.is_empty());
    let mut found = found.unwrap_or_default();
    match found.len() {
        0 | 1 => Ok(found.pop()),
        _ => Err(Unclear),
    }
}

fn joins_items(plan: &LogicalPlan) -> bool {
    matches!(plan, LogicalPlan::Join(_))
        || keeps_rows(plan) && !matches!(plan, LogicalPlan::SubqueryAlias(_))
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

fn named<'a>(plan: &'a LogicalPlan, name: &'a str) -> impl Iterator<Item = usize> + 'a {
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
    let within = match plan {
        LogicalPlan::Aggregate(aggregate) => match aggregate.group_expr.get(at) {
            Some(Expr::Column(column)) => {
                let at = aggregate.input.schema().maybe_index_of_column(column);
                at.map(|at| (0, at))
            }
            _ => None,
        },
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

fn in_the_corpus(plan: &LogicalPlan, columns: &[(usize, &str)]) -> bool {
    let grouped = |expr: Option<&Expr>, input: &LogicalPlan| match expr {
        Some(Expr::Column(column)) => input.schema().maybe_index_of_column(column),
        _ => None,
    };
    match plan {
        LogicalPlan::TableScan(scan) => {
            matches!(
                corpus_table(scan),
                Some("captures" | "documents" | "dom" | "links" | "json" | "csv")
            ) && columns
                .iter()
                .all(|&(at, name)| scan.projected_schema.field(at).name() == name)
        }
        LogicalPlan::Aggregate(aggregate) => {
            let input = &aggregate.input;
            let below = columns
                .iter()
                .map(|&(at, name)| Some((grouped(aggregate.group_expr.get(at), input)?, name)))
                .collect::<Option<Vec<_>>>();
            below.is_some_and(|columns| in_the_corpus(input, &columns))
        }
        LogicalPlan::Distinct(Distinct::All(input)) => in_the_corpus(input, columns),
        LogicalPlan::Union(union) => {
            let mut inputs = union.inputs.iter();
            inputs.all(|input| in_the_corpus(input, columns))
        }
        plan => {
            let mut inputs = Vec::new();
            let mut within = Vec::new();
            for &(at, name) in columns {
                let Some((input, at)) = below(plan, at) else {
                    return false;
                };
                inputs.push(input);
                within.push((at, name));
            }
            inputs.dedup();
            matches!(inputs.as_slice(), [input] if in_the_corpus(plan.inputs()[*input], &within))
        }
    }
}

pub(crate) fn strays(plan: &LogicalPlan) -> Result<bool> {
    let mut strays = false;
    plan.apply_with_subqueries(|plan| {
        let inputs = inputs(plan);
        each_call(plan, &mut |expr| {
            let call = Call::read(expr)?;
            if is_from_outside(expr) {
                strays = true;
                return Ok(());
            }
            if let Ok(Target::Keys(keys)) = resolve(&inputs, call.node.clone(), &call, "__css")
                && let Expr::Column(capture) = &keys.capture
            {
                let input = &inputs[keys.input];
                let at = input.schema().maybe_index_of_column(capture);
                strays |= !at.is_some_and(|at| in_the_corpus(input, &[(at, "capture_id")]));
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
