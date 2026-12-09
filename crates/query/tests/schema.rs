use std::path::PathBuf;

fn documented_columns(schema: &str, table: &str) -> Vec<(String, String)> {
    let heading = format!("### `{table}`");
    let section = schema
        .split_once(&heading)
        .unwrap_or_else(|| panic!("docs/schema.md has no section {heading}"))
        .1;
    let section = section.split("\n#").next().unwrap_or_default();
    section
        .lines()
        .filter_map(|line| {
            let mut cells = line.split('|').map(str::trim).skip(1);
            let name = cells.next()?.strip_prefix('`')?.strip_suffix('`')?;
            let kind = cells.next()?;
            Some((name.to_owned(), kind.to_owned()))
        })
        .collect()
}

#[test]
fn every_table_has_the_columns_the_schema_documents() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/schema.md");
    let schema = std::fs::read_to_string(path).unwrap();
    for (table, columns) in owc_query::tables() {
        let built: Vec<(String, String)> = columns
            .into_iter()
            .map(|(name, kind)| (name.to_owned(), kind.to_owned()))
            .collect();
        assert_eq!(
            built,
            documented_columns(&schema, table),
            "`{table}` in code and in docs/schema.md differ"
        );
    }
}
