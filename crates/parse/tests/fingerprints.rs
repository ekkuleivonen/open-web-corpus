#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use owc_parse::{
    CsvRow, Dom, Format, JsonOutcome, JsonRow, LIMITS, LinkRow, PARSER_VERSION, ScriptJsonOutcome,
    characters, csv_rows, dom, json_rows, links, script_json_rows, tsv_rows,
};
use saved_responses::{Saved, saved_responses};
use sha2::{Digest, Sha256};
use url::Url;

const WRITE_AGAIN: &str = "OWC_WRITE_FINGERPRINTS";

fn crate_directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn kept_file() -> PathBuf {
    crate_directory().join("fingerprints.txt")
}

struct Fingerprint(Sha256);

impl Fingerprint {
    fn new() -> Fingerprint {
        Fingerprint(Sha256::new())
    }

    fn number(&mut self, number: usize) {
        self.0.update((number as u64).to_le_bytes());
    }

    fn text(&mut self, text: &str) {
        self.number(text.len());
        self.0.update(text.as_bytes());
    }

    fn maybe_number(&mut self, number: Option<usize>) {
        self.0.update([u8::from(number.is_some())]);
        if let Some(number) = number {
            self.number(number);
        }
    }

    fn maybe_text(&mut self, text: Option<&str>) {
        self.0.update([u8::from(text.is_some())]);
        if let Some(text) = text {
            self.text(text);
        }
    }

    fn finish(self) -> String {
        self.0
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

fn of_rows<Row>(rows: &[Row], write: impl Fn(&mut Fingerprint, &Row)) -> Option<String> {
    if rows.is_empty() {
        return None;
    }
    let mut fingerprint = Fingerprint::new();
    fingerprint.number(rows.len());
    for row in rows {
        write(&mut fingerprint, row);
    }
    Some(fingerprint.finish())
}

fn of_dom(dom: &Dom) -> Option<String> {
    of_rows(&dom.nodes, |fingerprint, node| {
        fingerprint.number(node.node_index);
        fingerprint.maybe_number(node.parent_index);
        fingerprint.number(node.subtree_end_index);
        fingerprint.number(node.sibling_index);
        fingerprint.number(node.depth);
        fingerprint.text(node.kind.as_str());
        fingerprint.maybe_text(node.name.as_deref());
        fingerprint.maybe_text(node.namespace.as_deref());
        fingerprint.maybe_text(node.value.as_deref());
        fingerprint.maybe_number(node.attributes.as_ref().map(Vec::len));
        for (name, value) in node.attributes.iter().flatten() {
            fingerprint.text(name);
            fingerprint.text(value);
        }
        fingerprint.maybe_text(node.text_direct.as_deref());
        fingerprint.text(dom.text_of(node.node_index));
        fingerprint.number(node.text_start);
        fingerprint.number(node.text_end);
    })
}

fn of_links(rows: &[LinkRow]) -> Option<String> {
    of_rows(rows, |fingerprint, row| {
        fingerprint.number(row.node_index);
        fingerprint.text(&row.raw_href);
        fingerprint.maybe_text(row.anchor_text.as_deref());
        fingerprint.text(&row.target_url);
        fingerprint.text(&row.target_host);
        fingerprint.maybe_text(row.fragment.as_deref());
    })
}

fn of_json(rows: &[JsonRow]) -> Option<String> {
    of_rows(rows, |fingerprint, row| {
        fingerprint.maybe_number(row.node_index);
        fingerprint.number(row.value_index);
        fingerprint.maybe_number(row.parent_index);
        fingerprint.text(&row.path);
        fingerprint.number(row.array_indices.len());
        for index in &row.array_indices {
            fingerprint.number(*index);
        }
        fingerprint.text(row.kind.as_str());
        fingerprint.maybe_text(row.raw.as_deref());
        fingerprint.maybe_text(row.string_value.as_deref());
    })
}

fn of_csv(rows: &[CsvRow]) -> Option<String> {
    of_rows(rows, |fingerprint, row| {
        fingerprint.number(row.row_index);
        fingerprint.number(row.cells.len());
        for cell in &row.cells {
            fingerprint.text(cell);
        }
        fingerprint.text(&row.raw);
    })
}

fn tables_of(saved: &Saved) -> Vec<(&'static str, String)> {
    let format = saved.format();
    let characters = characters(&saved.body, format, saved.content_type.as_deref());
    let mut tables = Vec::new();
    let mut document = Fingerprint::new();
    document.text(&characters.text);
    tables.push(("documents", Some(document.finish())));
    let page = Url::parse(&saved.url).unwrap();
    let tree = match format {
        Format::Html => dom::html(&characters, &LIMITS),
        Format::Xml => dom::xml(&characters, &LIMITS),
        _ => None,
    };
    if let Some(tree) = &tree {
        tables.push(("dom", of_dom(tree)));
        tables.push((
            "links",
            links(tree, &page, &LIMITS).and_then(|rows| of_links(&rows)),
        ));
    }
    let json = match (format, &tree) {
        (Format::Json, _) => match json_rows(&characters.text, 0, &LIMITS) {
            JsonOutcome::Rows(rows) => of_json(&rows),
            _ => None,
        },
        (Format::Html, Some(tree)) => match script_json_rows(tree, &LIMITS) {
            ScriptJsonOutcome::Rows(rows) => of_json(&rows),
            ScriptJsonOutcome::OverLimit => None,
        },
        _ => None,
    };
    tables.push(("json", json));
    let csv = match format {
        Format::Csv => csv_rows(&characters.text, &LIMITS),
        Format::Tsv => tsv_rows(&characters.text, &LIMITS),
        _ => None,
    };
    tables.push(("csv", csv.and_then(|rows| of_csv(&rows))));
    tables
        .into_iter()
        .filter_map(|(table, fingerprint)| Some((table, fingerprint?)))
        .collect()
}

fn dependencies_in_manifest(manifest: &str) -> BTreeSet<String> {
    let mut built_with = false;
    let mut names = BTreeSet::new();
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            built_with = line.ends_with("dependencies]") && !line.ends_with("dev-dependencies]");
        } else if built_with && let Some((name, _)) = line.split_once('=') {
            names.insert(name.trim().to_owned());
        }
    }
    names.remove("");
    names
}

struct Package {
    name: String,
    version: String,
    dependencies: Vec<String>,
}

fn packages_in_lock(lock: &str) -> Vec<Package> {
    let quoted = |line: &str| {
        line.trim()
            .trim_end_matches(',')
            .trim_matches('"')
            .to_owned()
    };
    let mut packages = Vec::new();
    let mut in_dependencies = false;
    for line in lock.lines() {
        let line = line.trim();
        if line == "[[package]]" {
            packages.push(Package {
                name: String::new(),
                version: String::new(),
                dependencies: Vec::new(),
            });
            in_dependencies = false;
        } else if let Some(package) = packages.last_mut() {
            if in_dependencies {
                if line == "]" {
                    in_dependencies = false;
                } else {
                    package.dependencies.push(quoted(line));
                }
            } else if let Some(name) = line.strip_prefix("name = ") {
                package.name = quoted(name);
            } else if let Some(version) = line.strip_prefix("version = ") {
                package.version = quoted(version);
            } else if line == "dependencies = [" {
                in_dependencies = true;
            }
        }
    }
    packages
}

fn libraries() -> Vec<String> {
    let root = crate_directory().join("../..");
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    let manifest = std::fs::read_to_string(crate_directory().join("Cargo.toml")).unwrap();
    let packages = packages_in_lock(&lock);
    let find = |dependency: &str| {
        let mut words = dependency.split(' ');
        let name = words.next().unwrap();
        let version = words.next();
        let mut matching = packages.iter().filter(|package| {
            package.name == name && version.is_none_or(|version| package.version == version)
        });
        let found = matching.next().unwrap();
        assert!(matching.next().is_none(), "{dependency}");
        found
    };
    let parse = find("owc-parse");
    let wanted = dependencies_in_manifest(&manifest);
    let mut waiting: Vec<&Package> = parse
        .dependencies
        .iter()
        .filter(|dependency| wanted.contains(dependency.split(' ').next().unwrap()))
        .map(|dependency| find(dependency))
        .collect();
    assert_eq!(waiting.len(), wanted.len(), "{wanted:?}");
    let mut seen = BTreeSet::new();
    while let Some(package) = waiting.pop() {
        if seen.insert(format!("{} {}", package.name, package.version)) {
            waiting.extend(
                package
                    .dependencies
                    .iter()
                    .map(|dependency| find(dependency)),
            );
        }
    }
    seen.into_iter().collect()
}

fn toolchain() -> String {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let output = Command::new(rustc)
        .arg("--version")
        .current_dir(crate_directory())
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[derive(PartialEq, Eq)]
struct Kept {
    parser_version: String,
    limits: String,
    toolchain: String,
    libraries: Vec<String>,
    responses: BTreeMap<String, String>,
}

impl Kept {
    fn now() -> Kept {
        Kept {
            parser_version: PARSER_VERSION.to_string(),
            limits: format!(
                "rows {} text-bytes {} json-rows {} json-text-bytes {} depth {} \
                 attributes-or-cells {} csv-cells {}",
                LIMITS.rows,
                LIMITS.text_bytes,
                LIMITS.json_rows,
                LIMITS.json_text_bytes,
                LIMITS.depth,
                LIMITS.attributes_or_cells,
                LIMITS.csv_cells
            ),
            toolchain: toolchain(),
            libraries: libraries(),
            responses: saved_responses()
                .iter()
                .filter(|saved| saved.is_text())
                .map(|saved| {
                    let tables: Vec<String> = tables_of(saved)
                        .into_iter()
                        .map(|(table, fingerprint)| format!("{table} {fingerprint}"))
                        .collect();
                    (saved.id.clone(), tables.join(" "))
                })
                .collect(),
        }
    }

    fn read(path: &Path) -> Kept {
        let mut kept = Kept {
            parser_version: String::new(),
            limits: String::new(),
            toolchain: String::new(),
            libraries: Vec::new(),
            responses: BTreeMap::new(),
        };
        let text = std::fs::read_to_string(path).unwrap_or_default();
        for line in text.lines() {
            let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "parser-version" => kept.parser_version = rest.to_owned(),
                "limits" => kept.limits = rest.to_owned(),
                "toolchain" => kept.toolchain = rest.to_owned(),
                "library" => kept.libraries.push(rest.to_owned()),
                id => {
                    kept.responses.insert(id.to_owned(), rest.to_owned());
                }
            }
        }
        kept
    }

    fn write(&self, path: &Path) {
        let mut text = format!(
            "parser-version {}\nlimits {}\ntoolchain {}\n",
            self.parser_version, self.limits, self.toolchain
        );
        for library in &self.libraries {
            text.push_str(&format!("library {library}\n"));
        }
        for (id, tables) in &self.responses {
            text.push_str(&format!("{id} {tables}\n"));
        }
        std::fs::write(path, text).unwrap();
    }

    fn differences(&self, now: &Kept) -> Vec<String> {
        let mut differences = Vec::new();
        if self.limits != now.limits {
            differences.push(format!(
                "the limits were {:?} and are {:?}",
                self.limits, now.limits
            ));
        }
        if self.toolchain != now.toolchain {
            differences.push(format!(
                "the toolchain was {:?} and is {:?}",
                self.toolchain, now.toolchain
            ));
        }
        let kept: BTreeSet<&String> = self.libraries.iter().collect();
        let used: BTreeSet<&String> = now.libraries.iter().collect();
        for library in kept.difference(&used) {
            differences.push(format!("the library {library} is no longer used"));
        }
        for library in used.difference(&kept) {
            differences.push(format!("the library {library} is new"));
        }
        for (id, tables) in &self.responses {
            let Some(now_tables) = now.responses.get(id) else {
                continue;
            };
            let pairs = |tables: &str| -> BTreeMap<String, String> {
                let words: Vec<&str> = tables.split(' ').collect();
                words
                    .chunks(2)
                    .map(|pair| (pair[0].to_owned(), pair[1].to_owned()))
                    .collect()
            };
            let (was, is) = (pairs(tables), pairs(now_tables));
            let names: BTreeSet<&String> = was.keys().chain(is.keys()).collect();
            for table in names {
                let (was, is) = (was.get(table), is.get(table));
                if was != is {
                    differences.push(format!(
                        "saved response {id}: {table} was {}, is {}",
                        was.map_or("no rows", String::as_str),
                        is.map_or("no rows", String::as_str)
                    ));
                }
            }
        }
        differences
    }

    fn responses_new_or_gone(&self, now: &Kept) -> Vec<String> {
        let new = now
            .responses
            .keys()
            .filter(|id| !self.responses.contains_key(*id))
            .map(|id| format!("saved response {id} is new"));
        let gone = self
            .responses
            .keys()
            .filter(|id| !now.responses.contains_key(*id))
            .map(|id| format!("saved response {id} is gone"));
        new.chain(gone).collect()
    }
}

#[test]
fn the_rows_of_every_saved_response_and_what_they_are_built_with_are_as_kept() {
    let path = kept_file();
    let kept = Kept::read(&path);
    let now = Kept::now();
    let differences = kept.differences(&now);
    let version_raised = kept.parser_version != now.parser_version;
    if std::env::var_os(WRITE_AGAIN).is_some() {
        let raised_above = now.parser_version.parse::<u64>().unwrap()
            > kept.parser_version.parse::<u64>().unwrap();
        assert!(
            differences.is_empty() || raised_above,
            "These differ from {}, and the parser version is still {}. Raise PARSER_VERSION \
             in crates/parse/src/lib.rs first, then run make fingerprints again.\n{}",
            path.display(),
            kept.parser_version,
            differences.join("\n")
        );
        now.write(&path);
        return;
    }
    let new_or_gone = kept.responses_new_or_gone(&now);
    assert!(
        new_or_gone.is_empty(),
        "The saved responses are not those in {}. Run make fingerprints to write it again; \
         the parser version need not be raised for this.\n{}",
        path.display(),
        new_or_gone.join("\n")
    );
    assert!(
        differences.is_empty() && !version_raised,
        "The rows the parsers make, or what they are built with, are not what {} holds. \
         Raise PARSER_VERSION in crates/parse/src/lib.rs, if it is not raised already, and \
         run make fingerprints to write the file again.\nThe parser version in the file is {}, \
         and in the code {}.\n{}",
        path.display(),
        kept.parser_version,
        now.parser_version,
        differences.join("\n")
    );
}
