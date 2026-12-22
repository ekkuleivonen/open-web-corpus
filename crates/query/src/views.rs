use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use datafusion::catalog::MemorySchemaProvider;
use datafusion::common::TableReference;
use datafusion::prelude::SessionContext;
use datafusion::sql::parser::{DFParser, Statement as DFStatement};
use datafusion::sql::planner::object_name_to_table_reference;
use datafusion::sql::resolve::resolve_table_references;
use datafusion::sql::sqlparser::ast::Statement;
use serde::{Deserialize, Serialize};

pub const VIEW_SCHEMA: &str = "views";
pub const MAX_VIEW_NAME_LEN: usize = 64;
pub const MAX_VIEW_SQL_BYTES: usize = 32 * 1024;
pub const MAX_VIEW_DESCRIPTION_BYTES: usize = 8 * 1024;
pub const MAX_COLUMN_DESCRIPTIONS: usize = 128;
pub const MAX_COLUMN_DESCRIPTION_BYTES: usize = 256;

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
        if column.is_empty() || column.len() > MAX_VIEW_NAME_LEN {
            return Err(format!(
                "column description name must be between 1 and {MAX_VIEW_NAME_LEN} bytes"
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
        Some(table_ref.table().to_ascii_lowercase())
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

fn referenced_views_in_query(sql: &str) -> Vec<String> {
    let Ok(statements) = DFParser::parse_sql(sql) else {
        return Vec::new();
    };
    let mut found = BTreeSet::new();
    for statement in &statements {
        if let Ok((refs, _)) = resolve_table_references(statement, true) {
            found.extend(refs.iter().filter_map(view_name_from_ref));
        }
        if let DFStatement::Statement(inner) = statement
            && let Statement::ExplainTable { table_name, .. } = inner.as_ref()
            && let Ok(table_ref) = object_name_to_table_reference(table_name.clone(), true)
            && let Some(name) = view_name_from_ref(&table_ref)
        {
            found.insert(name);
        }
    }
    found.into_iter().collect()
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
) -> Result<Vec<ResolvedView>, String> {
    let schema = Arc::new(MemorySchemaProvider::new());
    context
        .catalog("datafusion")
        .ok_or_else(|| "default SQL catalog is unavailable".to_owned())?
        .register_schema(VIEW_SCHEMA, schema)
        .map_err(|error| error.to_string())?;

    let mut by_name: BTreeMap<&str, &FleetView> = BTreeMap::new();
    for view in views {
        by_name.insert(view.name.as_str(), view);
    }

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
        match context
            .sql_with_options(&view.sql, crate::only_questions())
            .await
        {
            Ok(frame) => {
                let schema = frame.schema().as_arrow().clone();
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
                let table = frame.into_view();
                if let Err(error) = context.register_table(
                    TableReference::partial(VIEW_SCHEMA, view.name.as_str()),
                    table,
                ) {
                    errors.insert(name, error.to_string());
                } else {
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

pub async fn resolve_views(views: &[FleetView]) -> Result<Vec<ResolvedView>, String> {
    let (_, resolved) =
        crate::context_over(SessionContext::new(), crate::empty_tables(), views).await?;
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
    resolved_candidate
        .ok_or_else(|| format!("view {VIEW_SCHEMA}.{} was not resolved", candidate.name))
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
}
