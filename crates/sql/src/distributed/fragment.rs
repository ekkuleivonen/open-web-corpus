use std::collections::{BTreeMap, BTreeSet};

use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{Result, ScalarValue, TableReference, plan_err};
use datafusion::datasource::provider_as_source;
use datafusion::logical_expr::{
    Distinct, Expr, JoinType, LogicalPlan, Operator, SubqueryAlias, TableScan,
};
use datafusion::prelude::SessionContext;
use datafusion_proto::logical_plan::AsLogicalPlan;
use datafusion_proto::protobuf::{
    LogicalExprNode, LogicalPlanNode, logical_expr_node::ExprType,
    logical_plan_node::LogicalPlanType,
};
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::{empty_tables, search};

const MAX_FRAGMENT_BYTES: usize = 64 << 10;
const MAX_PLAN_DEPTH: usize = 16;
const MAX_SCANS: usize = 8;
const MAX_EXPRS: usize = 512;
const MAX_LIKE_BYTES: usize = 4096;
const MAX_IN_LIST: usize = 1024;
const BLOCKED_FUNCTIONS: &[&str] = &[
    "repeat",
    "lpad",
    "rpad",
    "array_repeat",
    "range",
    "generate_series",
];

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Kind {
    Rows,
    Aggregate,
    TopK,
    Window,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Fragment {
    plan: Vec<u8>,
    kind: Kind,
    pub searches: bool,
}

fn capture_key(keys: &[LogicalExprNode]) -> bool {
    matches!(keys, [key] if matches!(&key.expr_type, Some(ExprType::Column(c)) if c.name == "capture_id"))
}

fn check_proto(
    node: &LogicalPlanNode,
    depth: usize,
    tables: &mut BTreeSet<String>,
    scans: &mut usize,
) -> Result<()> {
    use LogicalPlanType::*;
    if depth > MAX_PLAN_DEPTH {
        return plan_err!("remote SQL fragment too deep");
    }
    let input = match &node.logical_plan_type {
        Some(EmptyTableScan(s)) if s.filters.is_empty() => {
            *scans += 1;
            if *scans > MAX_SCANS {
                return plan_err!("too many remote SQL scans");
            }
            if let Some(name) = &s.table_name
                && let Ok(name) = TableReference::try_from(name.clone())
                && name.catalog().is_none_or(|c| c == "datafusion")
                && name.schema().is_none_or(|s| s == "public")
                && let Some((_, table)) =
                    empty_tables().into_iter().find(|(n, _)| *n == name.table())
                && s.schema == Some(table.schema().as_ref().try_into()?)
                && s.projection
                    .as_ref()
                    .is_none_or(|p| p.columns.len() <= table.schema().fields().len())
            {
                tables.insert(name.table().to_owned());
                return Ok(());
            }
            return plan_err!("unrecognised remote SQL table");
        }
        Some(CustomScan(s)) if s.filters.is_empty() && s.skip.is_none() => {
            *scans += 1;
            if *scans > MAX_SCANS {
                return plan_err!("too many remote SQL scans");
            }
            return Ok(());
        }
        Some(Projection(p)) if p.expr.len() <= 64 => &p.input,
        Some(Selection(s)) if s.expr.is_some() => &s.input,
        Some(SubqueryAlias(a)) => &a.input,
        Some(Sort(s)) if depth == 0 && (1..=100_000).contains(&s.fetch) && s.expr.len() <= 16 => {
            &s.input
        }
        Some(Aggregate(a)) if depth == 0 && a.group_expr.len() <= 32 && a.aggr_expr.len() <= 64 => {
            &a.input
        }
        Some(Distinct(d)) if depth == 0 => &d.input,
        Some(Window(w)) if depth <= 2 && w.window_expr.len() == 1 => &w.input,
        Some(Join(j))
            if matches!(
                j.join_type(),
                datafusion_proto_common::protobuf_common::JoinType::Inner
                    | datafusion_proto_common::protobuf_common::JoinType::Leftsemi
                    | datafusion_proto_common::protobuf_common::JoinType::Rightsemi
            ) && capture_key(&j.left_join_key)
                && capture_key(&j.right_join_key)
                && !j.null_aware =>
        {
            let Some(left) = &j.left else {
                return plan_err!("missing join input");
            };
            check_proto(left, depth + 1, tables, scans)?;
            &j.right
        }
        _ => {
            return plan_err!("unsupported remote SQL operation");
        }
    };
    let Some(child) = input else {
        return plan_err!("missing SQL input");
    };
    check_proto(child, depth + 1, tables, scans)
}

fn check_expr(expr: &Expr, total: &mut usize) -> Result<()> {
    let mut bad: Option<&'static str> = None;
    expr.apply(|node| {
        *total += 1;
        if *total > MAX_EXPRS {
            bad = Some("remote SQL expression too complex");
            return Ok(TreeNodeRecursion::Stop);
        }
        if node.is_volatile() {
            bad = Some("volatile function not allowed in remote SQL");
            return Ok(TreeNodeRecursion::Stop);
        }
        match node {
            Expr::ScalarSubquery(_)
            | Expr::InSubquery(_)
            | Expr::Exists(_)
            | Expr::OuterReferenceColumn(..) => {
                bad = Some("subquery not allowed in remote SQL");
                return Ok(TreeNodeRecursion::Stop);
            }
            Expr::Like(like) | Expr::SimilarTo(like) => {
                let ok_pattern = match &*like.pattern {
                    Expr::Literal(
                        ScalarValue::Utf8(Some(s))
                        | ScalarValue::Utf8View(Some(s))
                        | ScalarValue::LargeUtf8(Some(s)),
                        _,
                    ) => s.len() <= MAX_LIKE_BYTES,
                    _ => false,
                };
                if !ok_pattern {
                    bad = Some("unsupported LIKE pattern in remote SQL");
                    return Ok(TreeNodeRecursion::Stop);
                }
            }
            Expr::ScalarFunction(func)
                if BLOCKED_FUNCTIONS
                    .iter()
                    .any(|&name| name.eq_ignore_ascii_case(func.name())) =>
            {
                bad = Some("unbounded allocation function not allowed in remote SQL");
                return Ok(TreeNodeRecursion::Stop);
            }
            Expr::ScalarFunction(func) if func.name().starts_with("__css") => {
                bad = Some("css selectors from collected data stay with the asker");
                return Ok(TreeNodeRecursion::Stop);
            }
            Expr::InList(list) if list.list.len() > MAX_IN_LIST => {
                bad = Some("IN list too large in remote SQL");
                return Ok(TreeNodeRecursion::Stop);
            }
            _ => {}
        }
        Ok(TreeNodeRecursion::Continue)
    })?;
    if let Some(reason) = bad {
        return plan_err!("{reason}");
    }
    Ok(())
}

pub(super) fn verify_expressions(plan: &LogicalPlan) -> Result<()> {
    let mut total = 0usize;
    let mut error: Option<datafusion::common::DataFusionError> = None;
    plan.apply(|node| {
        for expr in node.expressions() {
            if let Err(err) = check_expr(&expr, &mut total) {
                error = Some(err);
                return Ok(TreeNodeRecursion::Stop);
            }
        }
        Ok(TreeNodeRecursion::Continue)
    })?;
    if let Some(err) = error {
        return Err(err);
    }
    Ok(())
}

fn map_view_ref(
    table_ref: &TableReference,
    aliases: &mut BTreeMap<String, TableReference>,
) -> Option<TableReference> {
    if table_ref.catalog().is_none_or(|c| c == "datafusion")
        && table_ref.schema() == Some(crate::views::VIEW_SCHEMA)
    {
        let key = table_ref.table().to_owned();
        let next = aliases.len();
        let mapped = aliases
            .entry(key)
            .or_insert_with(|| TableReference::bare(format!("__owc_v{next}")))
            .clone();
        Some(mapped)
    } else {
        None
    }
}

fn rewrite_name_view_refs(name: &str, aliases: &BTreeMap<String, TableReference>) -> String {
    let mut out = name.to_owned();
    for (view_name, mapped) in aliases {
        let full = format!("datafusion.{}.{view_name}.", crate::views::VIEW_SCHEMA);
        let partial = format!("{}.{view_name}.", crate::views::VIEW_SCHEMA);
        let replacement = format!("{}.", mapped.table());
        if out.contains(&full) {
            out = out.replace(&full, &replacement);
        }
        if out.contains(&partial) {
            out = out.replace(&partial, &replacement);
        }
    }
    out
}

fn rewrite_view_expr(
    expr: Expr,
    aliases: &mut BTreeMap<String, TableReference>,
    col_renames: &BTreeMap<String, String>,
) -> Result<Transformed<Expr>> {
    expr.transform_up(|e| match e {
        Expr::Column(mut col) => {
            let mut changed = false;
            if let Some(rel) = col.relation.as_ref()
                && let Some(mapped) = map_view_ref(rel, aliases)
            {
                col.relation = Some(mapped);
                changed = true;
            }
            if let Some(renamed) = col_renames.get(&col.name) {
                col.name = renamed.clone();
                changed = true;
            }
            Ok(if changed {
                Transformed::yes(Expr::Column(col))
            } else {
                Transformed::no(Expr::Column(col))
            })
        }
        Expr::Alias(mut alias) => {
            let mut changed = false;
            if let Some(rel) = alias.relation.as_ref()
                && let Some(mapped) = map_view_ref(rel, aliases)
            {
                alias.relation = Some(mapped);
                changed = true;
            }
            let rewritten_name = col_renames
                .get(&alias.name)
                .cloned()
                .unwrap_or_else(|| rewrite_name_view_refs(&alias.name, aliases));
            if rewritten_name != alias.name {
                alias.name = rewritten_name;
                changed = true;
            }
            Ok(if changed {
                Transformed::yes(Expr::Alias(alias))
            } else {
                Transformed::no(Expr::Alias(alias))
            })
        }
        other => Ok(Transformed::no(other)),
    })
}

pub(super) fn strip_view_aliases(plan: &LogicalPlan) -> Result<LogicalPlan> {
    let mut aliases = BTreeMap::new();
    let mut col_renames = BTreeMap::new();
    let transformed = plan.clone().transform_up(|node| {
        let old_fields: Vec<String> = node
            .schema()
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let updated = match node {
            LogicalPlan::SubqueryAlias(a) => {
                let mapped = map_view_ref(&a.alias, &mut aliases);
                let alias = mapped.unwrap_or(a.alias);
                LogicalPlan::SubqueryAlias(SubqueryAlias::try_new(a.input, alias)?)
            }
            other => {
                let rewritten =
                    other.map_expressions(|e| rewrite_view_expr(e, &mut aliases, &col_renames))?;
                rewritten.data.recompute_schema()?
            }
        };
        if old_fields.len() == updated.schema().fields().len() {
            for (old_name, new_field) in old_fields.into_iter().zip(updated.schema().fields()) {
                if old_name != *new_field.name() {
                    col_renames.insert(old_name, new_field.name().clone());
                }
            }
        }
        Ok(Transformed::yes(updated))
    })?;
    Ok(transformed.data)
}

impl Fragment {
    pub(super) fn new(plan: &LogicalPlan, kind: Kind) -> Result<Self> {
        let stripped = strip_view_aliases(plan)?;
        verify_expressions(&stripped)?;
        let proto = LogicalPlanNode::try_from_logical_plan(&stripped, &search::SearchCodec)?;
        let mut tables = BTreeSet::new();
        let mut scans = 0;
        check_proto(&proto, 0, &mut tables, &mut scans)?;
        let bytes = proto.encode_to_vec();
        if bytes.len() > MAX_FRAGMENT_BYTES {
            return plan_err!("remote SQL fragment too large");
        }
        Ok(Self {
            plan: bytes,
            kind,
            searches: !search::texts(&stripped).is_empty(),
        })
    }

    pub fn plan_bytes(&self) -> &[u8] {
        &self.plan
    }

    #[cfg(test)]
    pub(crate) async fn bind_for_test(&self, context: &SessionContext) -> Result<LogicalPlan> {
        self.bind(context).await
    }

    pub fn pattern(&self) -> &'static str {
        match self.kind {
            Kind::Rows => "rows",
            Kind::Aggregate => "aggregate",
            Kind::TopK => "top_k",
            Kind::Window => "window",
        }
    }

    pub(super) async fn bind(&self, context: &SessionContext) -> Result<LogicalPlan> {
        if self.plan.len() > MAX_FRAGMENT_BYTES {
            return plan_err!("remote SQL fragment too large");
        }
        let proto = LogicalPlanNode::try_decode(&self.plan)?;
        let mut tables = BTreeSet::new();
        let mut scans = 0;
        check_proto(&proto, 0, &mut tables, &mut scans)?;
        let plan = proto.try_into_logical_plan(&context.task_ctx(), &search::SearchCodec)?;
        let mut sources = BTreeMap::new();
        for table in &tables {
            let provider = context.table_provider(table.as_str()).await?;
            sources.insert(table.clone(), provider_as_source(provider));
        }
        let mut used = BTreeSet::new();
        let plan = search::bind(plan, context)?
            .transform_up(|node| {
                if let LogicalPlan::TableScan(mut scan) = node {
                    let name = scan.table_name.table().to_owned();
                    if search::is_search(&scan) {
                        return Ok(Transformed::no(LogicalPlan::TableScan(scan)));
                    }
                    let Some(source) = sources.get(&name) else {
                        return plan_err!("unassigned SQL table");
                    };
                    used.insert(name);
                    scan.source = source.clone();
                    Ok(Transformed::yes(LogicalPlan::TableScan(scan)))
                } else {
                    Ok(Transformed::no(node))
                }
            })?
            .data;
        if used != tables {
            return plan_err!("unassigned SQL table");
        }
        verify_expressions(&plan)?;
        let kind_matches = match self.kind {
            Kind::Rows => aligned(&plan),
            Kind::Aggregate => matches!(
                &plan,
                LogicalPlan::Aggregate(_) | LogicalPlan::Distinct(Distinct::All(_))
            ),
            Kind::TopK => matches!(&plan, LogicalPlan::Sort(s) if s.fetch.is_some()),
            Kind::Window => is_top_one_url_window(&plan),
        };
        if !kind_matches || !can_verify_bound(&plan) {
            return plan_err!("unverified SQL alignment");
        }
        Ok(plan)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Alignment {
    Capture,
    Row,
}

fn preserves_column(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Alias(a) => a.name != name || matches!(&*a.expr, Expr::Column(c) if c.name == name),
        _ => true,
    }
}

fn holds_captures(scan: &TableScan) -> bool {
    let table = scan.table_name.table();
    search::is_search(scan) || empty_tables().iter().any(|(name, _)| *name == table)
}

fn alignment(plan: &LogicalPlan) -> Option<Alignment> {
    match plan {
        LogicalPlan::TableScan(s) if s.skip.unwrap_or_default() == 0 && s.filters.is_empty() => {
            holds_captures(s).then_some(Alignment::Capture)
        }
        LogicalPlan::Join(j)
            if matches!(
                j.join_type,
                JoinType::Inner | JoinType::LeftSemi | JoinType::RightSemi
            ) =>
        {
            let [(Expr::Column(a), Expr::Column(b))] = j.on.as_slice() else {
                return None;
            };
            if a.name != "capture_id" || b.name != "capture_id" {
                return None;
            }
            let left = alignment(&j.left)?;
            let right = alignment(&j.right)?;
            (left == Alignment::Capture && right == Alignment::Capture)
                .then_some(Alignment::Capture)
        }
        LogicalPlan::Filter(f) => alignment(&f.input),
        LogicalPlan::SubqueryAlias(a) => alignment(&a.input),
        LogicalPlan::Projection(p) => {
            let inner = alignment(&p.input)?;
            let keeps_capture = inner == Alignment::Capture
                && p.expr.iter().all(|e| preserves_column(e, "capture_id"));
            Some(if keeps_capture {
                Alignment::Capture
            } else {
                Alignment::Row
            })
        }
        _ => None,
    }
}

pub(super) fn aligned(plan: &LogicalPlan) -> bool {
    alignment(plan).is_some()
}

pub(super) fn same_site(plan: &LogicalPlan) -> bool {
    same_site_with_views(plan, &[])
}

fn joins_on_capture_id(j: &datafusion::logical_expr::Join) -> bool {
    if j.on.iter().any(|(a, b)| {
        matches!(
            (a, b),
            (Expr::Column(a), Expr::Column(b)) if a.name == "capture_id" && b.name == "capture_id"
        )
    }) {
        return true;
    }
    let Some(filter) = &j.filter else {
        return false;
    };
    let left = j.left.schema();
    let right = j.right.schema();
    datafusion::logical_expr::utils::split_conjunction(filter)
        .into_iter()
        .any(|term| {
            matches!(
                term,
                Expr::BinaryExpr(b)
                    if b.op == Operator::Eq
                        && matches!(
                            (&*b.left, &*b.right),
                            (Expr::Column(a), Expr::Column(b))
                                if a.name == "capture_id"
                                    && b.name == "capture_id"
                                    && a != b
                                    && ((left.has_column(a) && right.has_column(b))
                                        || (left.has_column(b) && right.has_column(a)))
                        )
            )
        })
}

pub(super) fn same_site_with_views(plan: &LogicalPlan, views: &[LogicalPlan]) -> bool {
    match plan {
        LogicalPlan::TableScan(s) if s.skip.unwrap_or_default() == 0 && s.filters.is_empty() => {
            holds_captures(s)
        }
        LogicalPlan::Join(j)
            if matches!(
                j.join_type,
                JoinType::Inner | JoinType::LeftSemi | JoinType::RightSemi
            ) =>
        {
            joins_on_capture_id(j)
                && same_site_with_views(&j.left, views)
                && same_site_with_views(&j.right, views)
        }
        LogicalPlan::Filter(f) => same_site_with_views(&f.input, views),
        LogicalPlan::SubqueryAlias(a) => {
            views.contains(&a.input) || same_site_with_views(&a.input, views)
        }
        LogicalPlan::Distinct(Distinct::All(input)) => same_site_with_views(input, views),
        LogicalPlan::Projection(p) => {
            same_site_with_views(&p.input, views)
                && p.expr.iter().all(|e| {
                    preserves_column(e, "site")
                        && preserves_column(e, "host")
                        && preserves_column(e, "url")
                        && preserves_column(e, "capture_id")
                })
        }
        LogicalPlan::Aggregate(agg) => {
            same_site_with_views(&agg.input, views)
                && !agg
                    .group_expr
                    .iter()
                    .any(|e| matches!(e, Expr::GroupingSet(_)))
                && agg.group_expr.iter().chain(&agg.aggr_expr).all(|e| {
                    preserves_column(e, "site")
                        && preserves_column(e, "host")
                        && preserves_column(e, "url")
                        && preserves_column(e, "capture_id")
                })
        }
        _ => false,
    }
}

pub(super) fn is_top_one_url_window(plan: &LogicalPlan) -> bool {
    let filter = match plan {
        LogicalPlan::Projection(p) => match &*p.input {
            LogicalPlan::Filter(f) => f,
            _ => return false,
        },
        LogicalPlan::Filter(f) => f,
        _ => return false,
    };
    let LogicalPlan::Window(w) = &*filter.input else {
        return false;
    };
    let [Expr::WindowFunction(wf)] = w.window_expr.as_slice() else {
        return false;
    };
    if wf.fun.name() != "row_number" {
        return false;
    }
    let [Expr::Column(part)] = wf.params.partition_by.as_slice() else {
        return false;
    };
    if part.name != "url" {
        return false;
    }
    let wf_col = w.schema.field(w.input.schema().fields().len()).name();
    let is_one = matches!(
        &filter.predicate,
        Expr::BinaryExpr(b)
            if b.op == Operator::Eq
                && (matches!((&*b.left, &*b.right), (Expr::Column(c), Expr::Literal(ScalarValue::UInt64(Some(1)) | ScalarValue::Int64(Some(1)), _)) if c.name == *wf_col)
                    || matches!((&*b.right, &*b.left), (Expr::Column(c), Expr::Literal(ScalarValue::UInt64(Some(1)) | ScalarValue::Int64(Some(1)), _)) if c.name == *wf_col))
    );
    is_one && aligned(&w.input)
}

pub(super) fn can_ship_rows(plan: &LogicalPlan) -> bool {
    match plan {
        LogicalPlan::Sort(s) => s.fetch.is_some() && aligned(&s.input),
        other => aligned(other),
    }
}

pub(super) fn can_verify_bound(plan: &LogicalPlan) -> bool {
    match plan {
        LogicalPlan::Aggregate(a) => aligned(&a.input),
        LogicalPlan::Distinct(Distinct::All(input)) => aligned(input),
        other => can_ship_rows(other) || is_top_one_url_window(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion_proto::protobuf::{ListingTableScanNode, ProjectionNode};

    #[tokio::test]
    async fn a_projection_cannot_hide_a_file_or_network_scan_from_the_holder() {
        let scan = LogicalPlanNode {
            logical_plan_type: Some(LogicalPlanType::ListingScan(ListingTableScanNode {
                paths: vec![
                    "file:///unassigned".into(),
                    "https://unassigned.invalid/".into(),
                ],
                ..Default::default()
            })),
        };
        let plan = LogicalPlanNode {
            logical_plan_type: Some(LogicalPlanType::Projection(Box::new(ProjectionNode {
                input: Some(Box::new(scan)),
                ..Default::default()
            }))),
        };
        let fragment = Fragment {
            plan: plan.encode_to_vec(),
            kind: Kind::Rows,
            searches: false,
        };
        let error = fragment.bind(&SessionContext::new()).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported remote SQL operation")
        );
    }

    #[tokio::test]
    async fn volatile_functions_are_refused_in_remote_fragments() {
        let (ctx, _) = crate::context_over(SessionContext::new(), empty_tables(), &[], None)
            .await
            .unwrap();
        let plan = ctx
            .sql("SELECT url FROM captures WHERE random() > 0.5")
            .await
            .unwrap()
            .into_optimized_plan()
            .unwrap();
        let error = Fragment::new(&plan, Kind::Rows).err().unwrap();
        assert!(error.to_string().contains("volatile"), "{error}");
    }

    #[tokio::test]
    async fn unaligned_joins_oversized_in_lists_and_deep_plans_are_refused() {
        let (ctx, _) = crate::context_over(SessionContext::new(), empty_tables(), &[], None)
            .await
            .unwrap();
        let unaligned = ctx
            .sql("SELECT a.url FROM captures a JOIN captures b ON a.url = b.url")
            .await
            .unwrap()
            .into_optimized_plan()
            .unwrap();
        assert!(!can_verify_bound(&unaligned));
        assert!(Fragment::new(&unaligned, Kind::Rows).is_err());

        let items = (0..1025)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let big_in = ctx
            .sql(&format!(
                "SELECT url FROM captures WHERE http_status IN ({items})"
            ))
            .await
            .unwrap()
            .into_optimized_plan()
            .unwrap();
        let error = Fragment::new(&big_in, Kind::Rows).err().unwrap();
        assert!(error.to_string().contains("IN list too large"), "{error}");

        let mut node = LogicalPlanNode {
            logical_plan_type: Some(LogicalPlanType::EmptyTableScan(Default::default())),
        };
        for _ in 0..20 {
            node = LogicalPlanNode {
                logical_plan_type: Some(LogicalPlanType::Projection(Box::new(ProjectionNode {
                    input: Some(Box::new(node)),
                    ..Default::default()
                }))),
            };
        }
        let deep = Fragment {
            plan: node.encode_to_vec(),
            kind: Kind::Rows,
            searches: false,
        };
        let error = deep.bind(&ctx).await.unwrap_err();
        assert!(error.to_string().contains("too deep"), "{error}");

        let bomb = ctx
            .sql("SELECT repeat(url, 2000000000) FROM captures")
            .await
            .unwrap()
            .into_optimized_plan()
            .unwrap();
        let error = Fragment::new(&bomb, Kind::Rows).err().unwrap();
        assert!(error.to_string().contains("allocation"), "{error}");

        let long_pat = "a".repeat(MAX_LIKE_BYTES + 1);
        let similar = ctx
            .sql(&format!(
                "SELECT url FROM captures WHERE url SIMILAR TO '{long_pat}'"
            ))
            .await
            .unwrap()
            .into_optimized_plan()
            .unwrap();
        let error = Fragment::new(&similar, Kind::Rows).err().unwrap();
        assert!(error.to_string().contains("LIKE"), "{error}");
    }
}
