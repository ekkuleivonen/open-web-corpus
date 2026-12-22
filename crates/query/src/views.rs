use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use datafusion::catalog::MemorySchemaProvider;
use datafusion::common::TableReference;
use datafusion::common::tree_node::TreeNodeRecursion;
use datafusion::logical_expr::LogicalPlan;
use datafusion::prelude::SessionContext;
use datafusion::sql::parser::{DFParser, Statement as DFStatement};
use datafusion::sql::planner::object_name_to_table_reference;
use datafusion::sql::resolve::resolve_table_references;
use datafusion::sql::sqlparser::ast::Statement;
use serde::{Deserialize, Serialize};

pub const VIEW_SCHEMA: &str = "views";
pub const MAX_VIEW_NAME_LEN: usize = 64;
pub const MAX_COLUMN_NAME_LEN: usize = 128;
pub const MAX_VIEW_SQL_BYTES: usize = 32 * 1024;
pub const MAX_VIEW_DESCRIPTION_BYTES: usize = 8 * 1024;
pub const MAX_COLUMN_DESCRIPTIONS: usize = 128;
pub const MAX_COLUMN_DESCRIPTION_BYTES: usize = 256;
pub const MAX_VIEW_DEPTH: usize = 16;
const MAX_VIEW_PLAN_NODES: usize = 2_048;
const VALIDATION_MEMORY_BYTES: usize = 64 << 20;
const VALIDATION_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetView {
    pub name: String,
    pub sql: String,
    pub description: String,
    pub column_descriptions: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedColumn {
    pub name: String,
    pub data_type: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedView {
    pub name: String,
    pub sql: String,
    pub description: String,
    pub columns: Vec<ResolvedColumn>,
    pub uses: Vec<String>,
    pub used_by: Vec<String>,
    pub error: Option<String>,
}

pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("view name must not be empty".to_owned());
    }
    if name.len() > MAX_VIEW_NAME_LEN {
        return Err(format!(
            "view name must be at most {MAX_VIEW_NAME_LEN} characters"
        ));
    }
    let bytes = name.as_bytes();
    if !bytes[0].is_ascii_lowercase()
        || !bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
    {
        return Err(
            "view name must start with a lowercase letter and contain only lowercase letters, digits and underscores"
                .to_owned(),
        );
    }
    Ok(())
}

pub fn validate_fields(view: &FleetView) -> Result<(), String> {
    validate_name(&view.name)?;
    if view.sql.trim().is_empty() {
        return Err("view SQL must not be empty".to_owned());
    }
    if view.sql.len() > MAX_VIEW_SQL_BYTES {
        return Err(format!(
            "view SQL must be at most {MAX_VIEW_SQL_BYTES} bytes"
        ));
    }
    if view.sql.bytes().any(|byte| byte == 0) {
        return Err("view SQL must not contain NUL bytes".to_owned());
    }
    if view.description.len() > MAX_VIEW_DESCRIPTION_BYTES {
        return Err(format!(
            "view description must be at most {MAX_VIEW_DESCRIPTION_BYTES} bytes"
        ));
    }
    if view.description.bytes().any(|byte| byte == 0) {
        return Err("view description must not contain NUL bytes".to_owned());
    }
    if view.column_descriptions.len() > MAX_COLUMN_DESCRIPTIONS {
        return Err(format!(
            "view must have at most {MAX_COLUMN_DESCRIPTIONS} column descriptions"
        ));
    }
    for (column, description) in &view.column_descriptions {
        if column.is_empty() || column.len() > MAX_COLUMN_NAME_LEN {
            return Err(format!(
                "column description name must be between 1 and {MAX_COLUMN_NAME_LEN} bytes"
            ));
        }
        if column.chars().any(char::is_control) {
            return Err("column description name must not contain control characters".to_owned());
        }
        if description.len() > MAX_COLUMN_DESCRIPTION_BYTES {
            return Err(format!(
                "column description for {column} must be at most {MAX_COLUMN_DESCRIPTION_BYTES} bytes"
            ));
        }
        if description.chars().any(char::is_control) {
            return Err(format!(
                "column description for {column} must not contain control characters"
            ));
        }
    }
    Ok(())
}

fn view_name_from_ref(table_ref: &TableReference) -> Option<String> {
    if table_ref.catalog().is_none_or(|c| c == "datafusion")
        && table_ref.schema() == Some(VIEW_SCHEMA)
    {
        let name = table_ref.table();
        if validate_name(name).is_ok() {
            Some(name.to_owned())
        } else {
            None
        }
    } else {
        None
    }
}

fn parse_view_uses(sql: &str) -> Result<Vec<String>, String> {
    if sql.trim().is_empty() {
        return Err("view SQL must not be empty".to_owned());
    }
    let mut statements = DFParser::parse_sql(sql).map_err(|error| error.to_string())?;
    if statements.is_empty() {
        return Err("view SQL must not be empty".to_owned());
    }
    if statements.len() > 1 {
        return Err("view SQL must be a single SELECT query".to_owned());
    }
    let statement = statements.pop_front().expect("checked non-empty");
    if !matches!(
        &statement,
        DFStatement::Statement(inner) if matches!(inner.as_ref(), Statement::Query(_))
    ) {
        return Err("view SQL must be a read-only SELECT query".to_owned());
    }
    let (refs, _) =
        resolve_table_references(&statement, true).map_err(|error| error.to_string())?;
    let uses: BTreeSet<String> = refs.iter().filter_map(view_name_from_ref).collect();
    Ok(uses.into_iter().collect())
}

fn needs_all_views(sql: &str) -> bool {
    let Ok(statements) = DFParser::parse_sql(sql) else {
        return true;
    };
    for statement in &statements {
        match statement {
            DFStatement::Statement(inner) => match inner.as_ref() {
                Statement::ShowTables { .. }
                | Statement::ShowColumns { .. }
                | Statement::ShowFunctions { .. }
                | Statement::ShowVariable { .. }
                | Statement::ExplainTable { .. } => return true,
                _ => {}
            },
            _ => return true,
        }
        if let Ok((refs, _)) = resolve_table_references(statement, true)
            && refs.iter().any(|r| {
                r.schema()
                    .is_some_and(|s| s.eq_ignore_ascii_case("information_schema"))
            })
        {
            return true;
        }
    }
    false
}

fn collect_statement_view_refs(statement: &DFStatement, found: &mut BTreeSet<String>) {
    if let Ok((refs, _)) = resolve_table_references(statement, true) {
        found.extend(refs.iter().filter_map(view_name_from_ref));
    }
    if let DFStatement::Statement(inner) = statement {
        match inner.as_ref() {
            Statement::ExplainTable { table_name, .. } => {
                if let Ok(table_ref) = object_name_to_table_reference(table_name.clone(), true)
                    && let Some(name) = view_name_from_ref(&table_ref)
                {
                    found.insert(name);
                }
            }
            Statement::Explain { statement, .. } => {
                let nested = DFStatement::Statement(statement.clone());
                collect_statement_view_refs(&nested, found);
            }
            _ => {}
        }
    }
}

fn referenced_views_in_query(sql: &str) -> Vec<String> {
    let Ok(statements) = DFParser::parse_sql(sql) else {
        return Vec::new();
    };
    let mut found = BTreeSet::new();
    for statement in &statements {
        collect_statement_view_refs(statement, &mut found);
    }
    found.into_iter().collect()
}

fn count_plan_nodes(plan: &LogicalPlan) -> usize {
    let mut count = 0usize;
    let _ = plan.apply_with_subqueries(|_| {
        count += 1;
        Ok(TreeNodeRecursion::Continue)
    });
    count
}

pub(crate) fn broken_view_error(sql: &str, resolved: &[ResolvedView], fallback: String) -> String {
    let broken: BTreeMap<&str, &str> = resolved
        .iter()
        .filter_map(|view| Some((view.name.as_str(), view.error.as_deref()?)))
        .collect();
    if broken.is_empty() {
        return fallback;
    }
    for name in referenced_views_in_query(sql) {
        if let Some(reason) = broken.get(name.as_str()) {
            return format!("view {VIEW_SCHEMA}.{name} is invalid: {reason}");
        }
    }
    fallback
}

fn find_cycle(start: &str, uses: &BTreeMap<&str, Vec<String>>) -> Option<Vec<String>> {
    let mut queue = VecDeque::new();
    let mut parent: BTreeMap<&str, &str> = BTreeMap::new();
    if let Some(deps) = uses.get(start) {
        for dep in deps {
            if dep == start {
                return Some(vec![start.to_owned(), start.to_owned()]);
            }
            if let Some((&next, _)) = uses.get_key_value(dep.as_str())
                && !parent.contains_key(next)
            {
                parent.insert(next, start);
                queue.push_back(next);
            }
        }
    }
    while let Some(node) = queue.pop_front() {
        let Some(deps) = uses.get(node) else {
            continue;
        };
        for dep in deps {
            if dep == start {
                let mut path = vec![start.to_owned(), node.to_owned()];
                let mut current = node;
                while let Some(&prev) = parent.get(current) {
                    path.push(prev.to_owned());
                    if prev == start {
                        break;
                    }
                    current = prev;
                }
                path.reverse();
                return Some(path);
            }
            if let Some((&next, _)) = uses.get_key_value(dep.as_str())
                && !parent.contains_key(next)
            {
                parent.insert(next, node);
                queue.push_back(next);
            }
        }
    }
    None
}

pub(crate) async fn register_fleet_views(
    context: &SessionContext,
    views: &[FleetView],
    query_sql: Option<&str>,
) -> Result<Vec<ResolvedView>, String> {
    let schema = Arc::new(MemorySchemaProvider::new());
    context
        .catalog("datafusion")
        .ok_or_else(|| "default SQL catalog is unavailable".to_owned())?
        .register_schema(VIEW_SCHEMA, schema)
        .map_err(|error| error.to_string())?;

    let mut all_by_name: BTreeMap<&str, &FleetView> = BTreeMap::new();
    for view in views {
        all_by_name.insert(view.name.as_str(), view);
    }

    let selected: BTreeSet<&str> = match query_sql {
        Some(sql) if !needs_all_views(sql) => {
            let roots = referenced_views_in_query(sql);
            if roots.is_empty() {
                return Ok(Vec::new());
            }
            let mut visited = BTreeSet::new();
            let mut queue = VecDeque::new();
            for root in roots {
                if let Some((&key, _)) = all_by_name.get_key_value(root.as_str())
                    && visited.insert(key)
                {
                    queue.push_back(key);
                }
            }
            while let Some(name) = queue.pop_front() {
                if let Ok(uses) = parse_view_uses(&all_by_name[name].sql) {
                    for dep in uses {
                        if let Some((&key, _)) = all_by_name.get_key_value(dep.as_str())
                            && visited.insert(key)
                        {
                            queue.push_back(key);
                        }
                    }
                }
            }
            visited
        }
        _ => all_by_name.keys().copied().collect(),
    };

    let by_name: BTreeMap<&str, &FleetView> = all_by_name
        .into_iter()
        .filter(|(name, _)| selected.contains(name))
        .collect();

    let mut uses_map: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut used_by_map: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut errors: BTreeMap<&str, String> = BTreeMap::new();

    for (&name, &view) in &by_name {
        if let Err(error) = validate_fields(view) {
            errors.insert(name, error);
            uses_map.insert(name, Vec::new());
            continue;
        }
        match parse_view_uses(&view.sql) {
            Ok(uses) => {
                for dep in &uses {
                    if dep != name
                        && let Some((&target, _)) = by_name.get_key_value(dep.as_str())
                    {
                        used_by_map
                            .entry(target)
                            .or_default()
                            .insert(name.to_owned());
                    }
                }
                uses_map.insert(name, uses);
            }
            Err(error) => {
                errors.insert(name, error);
                uses_map.insert(name, Vec::new());
            }
        }
    }

    for &name in by_name.keys() {
        if errors.contains_key(name) {
            continue;
        }
        if let Some(cycle) = find_cycle(name, &uses_map) {
            let chain = cycle
                .into_iter()
                .map(|item| format!("{VIEW_SCHEMA}.{item}"))
                .collect::<Vec<_>>()
                .join(" -> ");
            errors.insert(name, format!("view references itself in a cycle: {chain}"));
        }
    }

    let active: BTreeSet<&str> = by_name
        .keys()
        .copied()
        .filter(|name| !errors.contains_key(name))
        .collect();
    let mut in_degree: BTreeMap<&str, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &name in &active {
        let mut degree = 0usize;
        if let Some(deps) = uses_map.get(name) {
            for dep in deps {
                if let Some(&dep_key) = active.get(dep.as_str()) {
                    degree += 1;
                    dependents.entry(dep_key).or_default().push(name);
                }
            }
        }
        in_degree.insert(name, degree);
    }

    let mut ready: BTreeSet<&str> = in_degree
        .iter()
        .filter_map(|(&name, &degree)| (degree == 0).then_some(name))
        .collect();
    let mut order = Vec::with_capacity(active.len());
    while let Some(name) = ready.pop_first() {
        order.push(name);
        if let Some(children) = dependents.get(name) {
            for &child in children {
                if let Some(degree) = in_degree.get_mut(child) {
                    *degree -= 1;
                    if *degree == 0 {
                        ready.insert(child);
                    }
                }
            }
        }
    }

    let mut columns_map: BTreeMap<&str, Vec<ResolvedColumn>> = BTreeMap::new();
    let mut depth_map: BTreeMap<&str, usize> = BTreeMap::new();
    for name in order {
        let view = by_name[name];
        let broken_dep = uses_map[name].iter().find_map(|dep| {
            errors
                .get(dep.as_str())
                .map(|reason| (dep.as_str(), reason.as_str()))
        });
        if let Some((dep, reason)) = broken_dep {
            errors.insert(
                name,
                format!("depends on {VIEW_SCHEMA}.{dep}, which is invalid: {reason}"),
            );
            continue;
        }
        let depth = 1 + uses_map[name]
            .iter()
            .filter_map(|dep| depth_map.get(dep.as_str()).copied())
            .max()
            .unwrap_or(0);
        if depth > MAX_VIEW_DEPTH {
            errors.insert(
                name,
                format!("view nesting depth exceeds the limit of {MAX_VIEW_DEPTH}"),
            );
            continue;
        }
        match context
            .sql_with_options(&view.sql, crate::only_questions())
            .await
        {
            Ok(frame) => {
                if count_plan_nodes(frame.logical_plan()) > MAX_VIEW_PLAN_NODES {
                    errors.insert(
                        name,
                        format!("view query plan exceeds the limit of {MAX_VIEW_PLAN_NODES} nodes"),
                    );
                    continue;
                }
                let schema = frame.schema().as_arrow().clone();
                let mut seen_cols = BTreeSet::new();
                let mut duplicate = None;
                for field in schema.fields() {
                    if !seen_cols.insert(field.name().as_str()) {
                        duplicate = Some(field.name().clone());
                        break;
                    }
                }
                if let Some(col) = duplicate {
                    errors.insert(name, format!("view has duplicate output column '{col}'"));
                    continue;
                }
                let columns = schema
                    .fields()
                    .iter()
                    .map(|field| {
                        let description = view
                            .column_descriptions
                            .get(field.name())
                            .map(|text| text.trim())
                            .filter(|text| !text.is_empty())
                            .map(str::to_owned);
                        ResolvedColumn {
                            name: field.name().clone(),
                            data_type: crate::type_name(field.data_type()),
                            description,
                        }
                    })
                    .collect();
                let table = Arc::new(datafusion::datasource::ViewTable::new(
                    frame.into_unoptimized_plan(),
                    Some(view.sql.clone()),
                ));
                if let Err(error) = context.register_table(
                    TableReference::partial(VIEW_SCHEMA, view.name.as_str()),
                    table,
                ) {
                    errors.insert(name, error.to_string());
                } else {
                    depth_map.insert(name, depth);
                    columns_map.insert(name, columns);
                }
            }
            Err(error) => {
                errors.insert(name, error.to_string());
            }
        }
    }

    let resolved = by_name
        .into_iter()
        .map(|(name, view)| ResolvedView {
            name: view.name.clone(),
            sql: view.sql.clone(),
            description: view.description.clone(),
            columns: columns_map.remove(name).unwrap_or_default(),
            uses: uses_map.remove(name).unwrap_or_default(),
            used_by: used_by_map
                .remove(name)
                .map(|set| set.into_iter().collect())
                .unwrap_or_default(),
            error: errors.remove(name),
        })
        .collect();
    Ok(resolved)
}

fn validation_limits() -> crate::QueryLimits {
    crate::QueryLimits {
        memory: VALIDATION_MEMORY_BYTES,
        scratch: 0,
        time: VALIDATION_TIMEOUT,
        output: 1 << 20,
    }
}

pub async fn resolve_views(views: &[FleetView]) -> Result<Vec<ResolvedView>, String> {
    let limits = validation_limits();
    let ctx = crate::session(limits)?;
    let (_, resolved) = tokio::time::timeout(
        limits.time,
        crate::context_over(ctx, crate::empty_tables(), views, None),
    )
    .await
    .map_err(|_| "view validation timed out".to_owned())??;
    Ok(resolved)
}

pub async fn validate_save(
    existing: &[FleetView],
    candidate: &FleetView,
) -> Result<ResolvedView, String> {
    validate_fields(candidate)?;
    let uses = parse_view_uses(&candidate.sql)?;
    if uses.iter().any(|dep| dep == &candidate.name) {
        return Err(format!(
            "view references itself in a cycle: {VIEW_SCHEMA}.{} -> {VIEW_SCHEMA}.{}",
            candidate.name, candidate.name
        ));
    }

    let before = resolve_views(existing).await?;
    let previously_healthy: BTreeSet<String> = before
        .into_iter()
        .filter(|view| view.error.is_none())
        .map(|view| view.name)
        .collect();

    let mut hypothetical: Vec<FleetView> = existing
        .iter()
        .filter(|view| view.name != candidate.name)
        .cloned()
        .collect();
    hypothetical.push(candidate.clone());

    let after = resolve_views(&hypothetical).await?;
    let mut resolved_candidate = None;
    for view in &after {
        if view.name == candidate.name {
            if let Some(error) = &view.error {
                return Err(error.clone());
            }
            resolved_candidate = Some(view.clone());
        }
    }
    let resolved_candidate = resolved_candidate
        .ok_or_else(|| format!("view {VIEW_SCHEMA}.{} was not resolved", candidate.name))?;
    let output_columns: BTreeSet<&str> = resolved_candidate
        .columns
        .iter()
        .map(|column| column.name.as_str())
        .collect();
    for key in candidate.column_descriptions.keys() {
        if !output_columns.contains(key.as_str()) {
            return Err(format!(
                "column description refers to unknown column '{key}'"
            ));
        }
    }
    for view in &after {
        if view.name != candidate.name
            && previously_healthy.contains(&view.name)
            && let Some(error) = &view.error
        {
            return Err(format!(
                "cannot update {VIEW_SCHEMA}.{}: breaks dependent view {VIEW_SCHEMA}.{} ({error})",
                candidate.name, view.name
            ));
        }
    }
    Ok(resolved_candidate)
}

pub fn plan_delete(
    existing: &[FleetView],
    name: &str,
    cascade: bool,
) -> Result<Vec<String>, String> {
    if !existing.iter().any(|view| view.name == name) {
        return Err(format!("view {VIEW_SCHEMA}.{name} does not exist"));
    }

    let mut used_by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for view in existing {
        for dep in parse_view_uses(&view.sql).unwrap_or_default() {
            if dep != view.name {
                used_by.entry(dep).or_default().push(view.name.clone());
            }
        }
    }

    let mut dependents = BTreeSet::new();
    let mut queue = VecDeque::from([name.to_owned()]);
    while let Some(current) = queue.pop_front() {
        if let Some(children) = used_by.get(&current) {
            for child in children {
                if child != name && dependents.insert(child.clone()) {
                    queue.push_back(child.clone());
                }
            }
        }
    }

    if !cascade && !dependents.is_empty() {
        let list = dependents
            .iter()
            .map(|dep| format!("{VIEW_SCHEMA}.{dep}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "cannot delete {VIEW_SCHEMA}.{name}: depended on by {list}"
        ));
    }

    dependents.insert(name.to_owned());
    Ok(dependents.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{QueryLimits, Value, ask_snapshot_with_views, distributed};
    use owc_store::Readers;
    use tokio::time::Instant;

    fn view(name: &str, sql: &str) -> FleetView {
        FleetView {
            name: name.to_owned(),
            sql: sql.to_owned(),
            description: String::new(),
            column_descriptions: BTreeMap::new(),
        }
    }

    async fn run_empty(
        sql: &str,
        views: &[FleetView],
    ) -> Result<(Vec<String>, Vec<Vec<Value>>), String> {
        let limits = QueryLimits::of_this_machine().unwrap();
        let readers = Arc::new(Readers::new());
        let guard = readers.enter();
        let deadline = Instant::now() + limits.time;
        let mut answer =
            ask_snapshot_with_views(Vec::new(), sql, limits, deadline, guard, views).await?;
        let columns = answer.columns.clone();
        let mut rows = Vec::new();
        while let Some(batch) = answer.next_rows().await {
            rows.extend(batch?);
        }
        Ok((columns, rows))
    }

    #[test]
    fn validates_names_and_fields() {
        for good in [
            "a",
            "ok_pages",
            "v2_report_99",
            &"a".repeat(MAX_VIEW_NAME_LEN),
        ] {
            assert!(validate_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Upper",
            "1starts_with_digit",
            "_leading_underscore",
            "has-dash",
            "has.dot",
            "has space",
            &"a".repeat(MAX_VIEW_NAME_LEN + 1),
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }

        let empty_sql = view("ok", "   ");
        assert!(validate_fields(&empty_sql).is_err());

        let nul_sql = view("ok", "SELECT 1\0");
        assert!(validate_fields(&nul_sql).is_err());

        let too_big_sql = view("ok", &" ".repeat(MAX_VIEW_SQL_BYTES + 1));
        assert!(validate_fields(&too_big_sql).is_err());

        let mut bad_col = view("ok", "SELECT 1 AS x");
        bad_col
            .column_descriptions
            .insert("x".to_owned(), "bad\nline".to_owned());
        assert!(validate_fields(&bad_col).is_err());
    }

    #[tokio::test]
    async fn rejects_ddl_dml_and_multi_statement_sql() {
        for sql in [
            "CREATE TABLE nope (a INT)",
            "DROP TABLE captures",
            "INSERT INTO captures (url) VALUES ('https://a.test/')",
            "SELECT * FROM captures; SELECT * FROM pages",
            "SELECT * FROM captures; DROP TABLE captures",
        ] {
            let candidate = view("bad", sql);
            let error = validate_save(&[], &candidate).await.unwrap_err();
            assert!(!error.is_empty(), "{sql}");
        }
    }

    #[tokio::test]
    async fn show_tables_describe_and_view_on_view_queries_work() {
        let mut a = view(
            "ok_pages",
            "SELECT url, site, capture_id FROM pages WHERE site IS NOT NULL",
        );
        a.description = "Unflagged pages with a site".to_owned();
        a.column_descriptions
            .insert("url".to_owned(), "  Page address  ".to_owned());
        a.column_descriptions
            .insert("site".to_owned(), "   ".to_owned());

        let b = view(
            "site_urls",
            "SELECT site, url FROM views.ok_pages ORDER BY url",
        );
        let views = vec![b.clone(), a.clone()];

        let resolved = resolve_views(&views).await.unwrap();
        assert_eq!(resolved.len(), 2);
        let ok_pages = resolved.iter().find(|v| v.name == "ok_pages").unwrap();
        assert_eq!(ok_pages.error, None);
        assert_eq!(ok_pages.uses, Vec::<String>::new());
        assert_eq!(ok_pages.used_by, vec!["site_urls".to_owned()]);
        assert_eq!(ok_pages.columns[0].name, "url");
        assert_eq!(ok_pages.columns[0].data_type, "text");
        assert_eq!(
            ok_pages.columns[0].description.as_deref(),
            Some("Page address")
        );
        assert_eq!(ok_pages.columns[1].name, "site");
        assert_eq!(ok_pages.columns[1].description, None);

        let site_urls = resolved.iter().find(|v| v.name == "site_urls").unwrap();
        assert_eq!(site_urls.error, None);
        assert_eq!(site_urls.uses, vec!["ok_pages".to_owned()]);
        assert_eq!(site_urls.used_by, Vec::<String>::new());

        let (_, tables_rows) = run_empty("SHOW TABLES", &views).await.unwrap();
        let has_ok_pages = tables_rows.iter().any(|row| {
            row.get(1) == Some(&Value::Text("views".to_owned()))
                && row.get(2) == Some(&Value::Text("ok_pages".to_owned()))
        });
        let has_site_urls = tables_rows.iter().any(|row| {
            row.get(1) == Some(&Value::Text("views".to_owned()))
                && row.get(2) == Some(&Value::Text("site_urls".to_owned()))
        });
        assert!(has_ok_pages, "{tables_rows:?}");
        assert!(has_site_urls, "{tables_rows:?}");

        let (_, desc_rows) = run_empty("DESCRIBE views.site_urls", &views).await.unwrap();
        let described_cols: Vec<_> = desc_rows
            .iter()
            .filter_map(|row| match row.first() {
                Some(Value::Text(name)) => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(described_cols, vec!["site", "url"]);

        let (cols, rows) = run_empty("SELECT * FROM views.site_urls", &views)
            .await
            .unwrap();
        assert_eq!(cols, vec!["site", "url"]);
        assert!(rows.is_empty());

        let const_views = vec![
            view("base_nums", "SELECT 1 AS n UNION ALL SELECT 2 AS n"),
            view(
                "doubled",
                "SELECT n, n * 2 AS twice FROM views.base_nums ORDER BY n",
            ),
        ];
        let (cols, rows) = run_empty("SELECT n, twice FROM views.doubled", &const_views)
            .await
            .unwrap();
        assert_eq!(cols, vec!["n", "twice"]);
        assert_eq!(
            rows,
            vec![
                vec![Value::Integer(1), Value::Integer(2)],
                vec![Value::Integer(2), Value::Integer(4)],
            ]
        );
    }

    #[tokio::test]
    async fn rejects_self_reference_and_multi_hop_cycles() {
        let self_ref = view("loop_self", "SELECT * FROM views.loop_self");
        let err = validate_save(&[], &self_ref).await.unwrap_err();
        assert!(err.contains("cycle"), "{err}");

        let existing = vec![
            view("a", "SELECT url FROM captures"),
            view("b", "SELECT url FROM views.a"),
        ];
        let cyclic_a = view("a", "SELECT url FROM views.b");
        let err = validate_save(&existing, &cyclic_a).await.unwrap_err();
        assert!(err.contains("cycle"), "{err}");

        let offline_cycle = vec![
            view("a", "SELECT * FROM views.b"),
            view("b", "SELECT * FROM views.a"),
            view("c", "SELECT * FROM views.a"),
            view("healthy", "SELECT url FROM captures"),
        ];
        let resolved = resolve_views(&offline_cycle).await.unwrap();
        let ra = resolved.iter().find(|v| v.name == "a").unwrap();
        let rb = resolved.iter().find(|v| v.name == "b").unwrap();
        let rc = resolved.iter().find(|v| v.name == "c").unwrap();
        let rh = resolved.iter().find(|v| v.name == "healthy").unwrap();
        assert!(ra.error.as_deref().unwrap().contains("cycle"));
        assert!(rb.error.as_deref().unwrap().contains("cycle"));
        assert!(rc.error.as_deref().unwrap().contains("depends on views.a"));
        assert_eq!(rh.error, None);
    }

    #[tokio::test]
    async fn validate_save_blocks_breaking_dependents_and_plan_delete_handles_restrict_and_cascade()
    {
        let a = view("a", "SELECT url, site FROM captures");
        let b = view("b", "SELECT url, site FROM views.a");
        let c = view("c", "SELECT site FROM views.b");
        let existing = vec![a, b, c];

        let broken_a = view("a", "SELECT url FROM captures");
        let err = validate_save(&existing, &broken_a).await.unwrap_err();
        assert!(err.contains("views.b"), "{err}");

        let compatible_a = view("a", "SELECT url, site, http_status FROM captures");
        let saved = validate_save(&existing, &compatible_a).await.unwrap();
        assert_eq!(saved.error, None);
        assert_eq!(saved.columns.len(), 3);

        let restrict_err = plan_delete(&existing, "a", false).unwrap_err();
        assert_eq!(
            restrict_err,
            "cannot delete views.a: depended on by views.b, views.c"
        );

        let cascaded = plan_delete(&existing, "a", true).unwrap();
        assert_eq!(cascaded, vec!["a", "b", "c"]);

        let leaf = plan_delete(&existing, "c", false).unwrap();
        assert_eq!(leaf, vec!["c"]);

        let missing = plan_delete(&existing, "missing", false).unwrap_err();
        assert!(missing.contains("views.missing"), "{missing}");
    }

    #[tokio::test]
    async fn offline_broken_view_does_not_block_healthy_queries_and_reports_reason() {
        let broken = view("orphan", "SELECT url FROM views.deleted_upstream");
        let healthy = view("live", "SELECT 42 AS answer");
        let views = vec![broken, healthy];

        let resolved = resolve_views(&views).await.unwrap();
        let orphan = resolved.iter().find(|v| v.name == "orphan").unwrap();
        let live = resolved.iter().find(|v| v.name == "live").unwrap();
        assert!(orphan.error.is_some());
        assert_eq!(live.error, None);

        let (_, rows) = run_empty("SELECT answer FROM views.live", &views)
            .await
            .unwrap();
        assert_eq!(rows, vec![vec![Value::Integer(42)]]);

        let (_, cap_rows) = run_empty("SELECT count(*) FROM captures", &views)
            .await
            .unwrap();
        assert_eq!(cap_rows, vec![vec![Value::Integer(0)]]);

        let err = run_empty("SELECT * FROM views.orphan", &views)
            .await
            .unwrap_err();
        assert!(
            err.contains("views.orphan") && err.contains("deleted_upstream"),
            "{err}"
        );

        let dist_err = distributed::question_with_views(
            "SELECT * FROM views.orphan",
            QueryLimits::of_this_machine().unwrap(),
            &views,
        )
        .await
        .err()
        .unwrap();
        assert!(
            dist_err.contains("views.orphan") && dist_err.contains("deleted_upstream"),
            "{dist_err}"
        );

        let unrelated = view("fresh", "SELECT 7 AS n");
        let saved = validate_save(&views, &unrelated).await.unwrap();
        assert_eq!(saved.error, None);
    }

    #[tokio::test]
    async fn site_targets_narrows_through_fleet_views_and_view_on_view() {
        let limits = QueryLimits::of_this_machine().unwrap();
        let views = vec![
            view("page_base", "SELECT url, host, site, capture_id FROM pages"),
            view(
                "page_headings",
                "SELECT p.url, p.site, d.text FROM views.page_base p JOIN dom d ON d.capture_id = p.capture_id WHERE d.name = 'h1'",
            ),
            view(
                "page_json",
                "SELECT p.url, p.site, j.raw FROM views.page_base p JOIN json j ON j.capture_id = p.capture_id",
            ),
            view("aliased_site", "SELECT path AS site FROM captures"),
            view(
                "unaligned_join",
                "SELECT p.url, p.site, d.text FROM views.page_base p JOIN dom d ON d.capture_id = d.capture_id",
            ),
        ];

        let q1 = distributed::question_with_views(
            "SELECT * FROM views.page_base WHERE site = 'a.test'",
            limits,
            &views,
        )
        .await
        .unwrap();
        assert_eq!(
            q1.site_targets().await,
            Some(BTreeMap::from([(
                "a.test".to_owned(),
                distributed::SiteScope::All
            )]))
        );

        let q2 = distributed::question_with_views(
            "SELECT * FROM views.page_headings WHERE site = 'a.test'",
            limits,
            &views,
        )
        .await
        .unwrap();
        assert_eq!(
            q2.site_targets().await,
            Some(BTreeMap::from([(
                "a.test".to_owned(),
                distributed::SiteScope::All
            )]))
        );

        let q3 = distributed::question_with_views(
            "SELECT * FROM views.page_json WHERE url = 'https://a.test/data.json'",
            limits,
            &views,
        )
        .await
        .unwrap();
        assert_eq!(
            q3.site_targets().await,
            Some(BTreeMap::from([(
                "a.test".to_owned(),
                distributed::SiteScope::Urls(BTreeSet::from([
                    "https://a.test/data.json".to_owned()
                ]))
            )]))
        );

        let q4 = distributed::question_with_views(
            "SELECT * FROM views.aliased_site WHERE site = 'a.test'",
            limits,
            &views,
        )
        .await
        .unwrap();
        assert_eq!(q4.site_targets().await, None);

        let q5 = distributed::question_with_views(
            "SELECT * FROM views.unaligned_join WHERE site = 'a.test'",
            limits,
            &views,
        )
        .await
        .unwrap();
        assert_eq!(q5.site_targets().await, None);
    }

    #[tokio::test]
    async fn distributed_fragments_strip_private_view_names_and_bind_cleanly() {
        let limits = QueryLimits::of_this_machine().unwrap();
        let views = vec![
            view(
                "secret_price_tracker",
                "SELECT p.site, p.url, p.capture_id, CAST(j.raw AS DOUBLE) AS price FROM json j JOIN pages p USING (capture_id) WHERE j.path = '[\"offers\",\"price\"]'",
            ),
            view(
                "secret_expensive_tracker",
                "SELECT site, url, capture_id, price FROM views.secret_price_tracker WHERE price >= 100",
            ),
        ];

        let queries = [
            "SELECT url, price FROM views.secret_price_tracker WHERE site = 'shop.test'",
            "SELECT url, price + 1 FROM views.secret_price_tracker WHERE site = 'shop.test' ORDER BY price + 1 LIMIT 5",
            "SELECT url, price FROM views.secret_expensive_tracker WHERE site = 'shop.test'",
            "SELECT site, count(*) AS n, sum(price) AS total FROM views.secret_expensive_tracker WHERE site = 'shop.test' GROUP BY site",
            "SELECT t.url, d.text FROM views.secret_expensive_tracker t JOIN dom d ON d.capture_id = t.capture_id WHERE t.site = 'shop.test'",
        ];

        let (holder_ctx, _) = crate::context_over(
            crate::session(limits).unwrap(),
            crate::empty_tables(),
            &[],
            None,
        )
        .await
        .unwrap();

        for sql in queries {
            let distributed = distributed::question_with_views(sql, limits, &views)
                .await
                .unwrap()
                .distribute()
                .unwrap();
            assert!(!distributed.fragments.is_empty(), "{sql}");
            for fragment in &distributed.fragments {
                let bytes = fragment.plan_bytes();
                let text = String::from_utf8_lossy(bytes);
                assert!(
                    !text.contains("secret_price_tracker"),
                    "leaked view name in fragment for {sql}: {text}"
                );
                assert!(
                    !text.contains("secret_expensive_tracker"),
                    "leaked nested view name in fragment for {sql}: {text}"
                );
                let bound = fragment.bind_for_test(&holder_ctx).await.unwrap();
                let physical = holder_ctx
                    .state()
                    .create_physical_plan(&bound)
                    .await
                    .unwrap();
                let batches = datafusion::physical_plan::collect(physical, holder_ctx.task_ctx())
                    .await
                    .unwrap();
                assert!(batches.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn validate_save_enforces_unique_columns_known_descriptions_and_depth_limit() {
        let dup = view(
            "dup_cols",
            "SELECT a.url, b.url FROM captures a JOIN captures b USING (capture_id)",
        );
        let err = validate_save(&[], &dup).await.unwrap_err();
        assert!(err.contains("duplicate output column"), "{err}");

        let mut unknown_desc = view("ok_cols", "SELECT url, site FROM captures");
        unknown_desc
            .column_descriptions
            .insert("nonexistent".to_owned(), "Does not exist".to_owned());
        let err = validate_save(&[], &unknown_desc).await.unwrap_err();
        assert!(err.contains("unknown column 'nonexistent'"), "{err}");

        let long_col = "c".repeat(80);
        let mut long_col_view = view(
            "long_col",
            &format!("SELECT url AS {long_col} FROM captures"),
        );
        long_col_view.column_descriptions.insert(
            long_col.clone(),
            "Long column name within 128 bytes".to_owned(),
        );
        let saved = validate_save(&[], &long_col_view).await.unwrap();
        assert_eq!(saved.columns[0].name, long_col);
        assert_eq!(
            saved.columns[0].description.as_deref(),
            Some("Long column name within 128 bytes")
        );

        let mut chain = vec![view("level_1", "SELECT url FROM captures")];
        for i in 2..=MAX_VIEW_DEPTH {
            chain.push(view(
                &format!("level_{i}"),
                &format!("SELECT url FROM views.level_{}", i - 1),
            ));
        }
        let at_limit = chain.pop().unwrap();
        assert!(validate_save(&chain, &at_limit).await.is_ok());
        chain.push(at_limit);

        let too_deep = view(
            "level_too_deep",
            &format!("SELECT url FROM views.level_{MAX_VIEW_DEPTH}"),
        );
        let err = validate_save(&chain, &too_deep).await.unwrap_err();
        assert!(err.contains("nesting depth"), "{err}");
    }

    #[tokio::test]
    async fn non_view_queries_skip_planning_fleet_views_and_metadata_queries_register_all() {
        let views = vec![
            view("base_a", "SELECT url, site FROM captures"),
            view("derived_b", "SELECT site FROM views.base_a"),
            view("unrelated_c", "SELECT url FROM captures"),
        ];

        let (ctx_plain, resolved_plain) = crate::context_over(
            SessionContext::new(),
            crate::empty_tables(),
            &views,
            Some("SELECT count(*) FROM captures"),
        )
        .await
        .unwrap();
        assert!(resolved_plain.is_empty());
        assert!(
            ctx_plain
                .catalog("datafusion")
                .unwrap()
                .schema(VIEW_SCHEMA)
                .unwrap()
                .table_names()
                .is_empty()
        );

        let (ctx_quoted_upper, resolved_upper) = crate::context_over(
            SessionContext::new(),
            crate::empty_tables(),
            &views,
            Some("SELECT * FROM views.\"Base_A\""),
        )
        .await
        .unwrap();
        assert!(resolved_upper.is_empty());
        assert!(
            ctx_quoted_upper
                .catalog("datafusion")
                .unwrap()
                .schema(VIEW_SCHEMA)
                .unwrap()
                .table_names()
                .is_empty()
        );

        let (ctx_subset, resolved_subset) = crate::context_over(
            SessionContext::new(),
            crate::empty_tables(),
            &views,
            Some("SELECT site FROM views.derived_b"),
        )
        .await
        .unwrap();
        let registered: BTreeSet<String> = ctx_subset
            .catalog("datafusion")
            .unwrap()
            .schema(VIEW_SCHEMA)
            .unwrap()
            .table_names()
            .into_iter()
            .collect();
        assert_eq!(
            registered,
            BTreeSet::from(["base_a".to_owned(), "derived_b".to_owned()])
        );
        assert_eq!(resolved_subset.len(), 2);

        for meta_sql in ["SHOW TABLES", "SELECT * FROM information_schema.views"] {
            let (ctx_meta, _) = crate::context_over(
                SessionContext::new(),
                crate::empty_tables(),
                &views,
                Some(meta_sql),
            )
            .await
            .unwrap();
            let all: BTreeSet<String> = ctx_meta
                .catalog("datafusion")
                .unwrap()
                .schema(VIEW_SCHEMA)
                .unwrap()
                .table_names()
                .into_iter()
                .collect();
            assert_eq!(
                all,
                BTreeSet::from([
                    "base_a".to_owned(),
                    "derived_b".to_owned(),
                    "unrelated_c".to_owned(),
                ]),
                "{meta_sql}"
            );
        }
    }
}
