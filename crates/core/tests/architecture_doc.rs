//! The crate table of `docs/architecture.md` ("Crates and responsibilities") says what the
//! manifests say. Every workspace member has a row and every row is a member; a row's "Depends
//! on" cell names exactly the workspace crates its manifest's `[dependencies]` name (a target's
//! own dependencies too; dev and build dependencies left out); and the drawing under the table
//! names every member but the benchmarks. A crate added, removed or given another workspace
//! dependency fails here until its row says so.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The page, from the workspace root.
const PAGE: &str = "docs/architecture.md";

/// The heading of the section that holds the table and the drawing.
const SECTION: &str = "## Crates and responsibilities";

/// The member the drawing leaves out: not product code.
const NOT_DRAWN: &str = "datarig-bench";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn manifest(path: &Path) -> toml::Table {
    toml::from_str(&read(path)).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A workspace member: its directory and the names of the packages its `[dependencies]` and
/// `[target.*.dependencies]` take (all of them; the caller keeps the workspace's).
struct Member {
    dir: String,
    deps: BTreeSet<String>,
}

/// The package names a dependency table takes: a key, or the `package` it renames.
fn dependency_names(table: Option<&toml::Value>) -> BTreeSet<String> {
    let Some(table) = table.and_then(toml::Value::as_table) else { return BTreeSet::new() };
    table
        .iter()
        .map(|(key, value)| value.get("package").and_then(toml::Value::as_str).unwrap_or(key).to_string())
        .collect()
}

/// Every member of the root manifest's `[workspace] members`, by package name.
fn members() -> BTreeMap<String, Member> {
    let root = root();
    let workspace = manifest(&root.join("Cargo.toml"));
    let list = workspace
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array)
        .expect("[workspace] members in the root Cargo.toml");
    let mut out = BTreeMap::new();
    for dir in list {
        let dir = dir.as_str().expect("a member is a path");
        assert!(!dir.contains(['*', '?', '[']), "member {dir:?}: list the members, this check does not expand globs");
        let m = manifest(&root.join(dir).join("Cargo.toml"));
        let name = m
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            .unwrap_or_else(|| panic!("{dir}/Cargo.toml has no package name"))
            .to_string();
        let mut deps = dependency_names(m.get("dependencies"));
        if let Some(targets) = m.get("target").and_then(toml::Value::as_table) {
            for target in targets.values() {
                deps.extend(dependency_names(target.get("dependencies")));
            }
        }
        out.insert(name, Member { dir: dir.to_string(), deps });
    }
    out
}

/// The section's text, up to the next heading of its level.
fn section() -> String {
    let text = read(&root().join(PAGE));
    let start = text.find(SECTION).unwrap_or_else(|| panic!("{PAGE} has no {SECTION:?}"));
    let rest = &text[start + SECTION.len()..];
    rest[..rest.find("\n## ").unwrap_or(rest.len())].to_string()
}

/// The names in `code spans` of `text` that start with `datarig-`.
fn crate_names(text: &str) -> BTreeSet<String> {
    text.split('`').skip(1).step_by(2).filter(|s| s.starts_with("datarig-")).map(str::to_string).collect()
}

/// The table's rows: the crate the first cell names, with the crates its "Depends on" cell (the
/// last) names.
fn rows() -> Vec<(String, BTreeSet<String>)> {
    section()
        .lines()
        .filter(|l| l.starts_with("| `"))
        .map(|l| {
            let cells: Vec<&str> = l.trim().trim_matches('|').split('|').map(str::trim).collect();
            assert!(cells.len() == 3, "{PAGE}: a row of the crate table has {} cells, not 3: {l}", cells.len());
            (cells[0].trim_matches('`').to_string(), crate_names(cells[2]))
        })
        .collect()
}

/// The words of the drawing: the first fenced block of the section.
fn drawing() -> BTreeSet<String> {
    let section = section();
    let block = section.split("```").nth(1).unwrap_or_else(|| panic!("{PAGE}: no drawing under the crate table"));
    block
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Fails with every problem found, one per line.
fn report(problems: &[String]) {
    assert!(problems.is_empty(), "{PAGE}:\n{}", problems.join("\n"));
}

#[test]
fn every_member_has_a_row_and_every_row_is_a_member() {
    let members = members();
    let rows = rows();
    let named: BTreeSet<&str> = rows.iter().map(|(name, _)| name.as_str()).collect();
    let mut problems = Vec::new();
    for (name, m) in &members {
        if !named.contains(name.as_str()) {
            problems.push(format!("the crate table has no row for `{name}` ({}): add one", m.dir));
        }
    }
    let mut seen = BTreeSet::new();
    for (name, _) in &rows {
        if !members.contains_key(name) {
            problems.push(format!("the row `{name}` names no workspace member: remove the row or fix its name"));
        }
        if !seen.insert(name) {
            problems.push(format!("the crate table has two rows for `{name}`: keep one"));
        }
    }
    report(&problems);
}

#[test]
fn each_row_names_the_workspace_crates_it_depends_on() {
    let members = members();
    let mut problems = Vec::new();
    for (name, says) in rows() {
        let Some(m) = members.get(&name) else { continue };
        let takes: BTreeSet<String> = m.deps.iter().filter(|d| members.contains_key(*d)).cloned().collect();
        let missing: Vec<&String> = takes.difference(&says).collect();
        let extra: Vec<&String> = says.difference(&takes).collect();
        if !missing.is_empty() || !extra.is_empty() {
            problems.push(format!(
                "fix the \"Depends on\" cell of the `{name}` row: {}/Cargo.toml's [dependencies] take {takes:?}; \
                 the cell leaves out {missing:?} and names {extra:?}, which it does not take",
                m.dir
            ));
        }
    }
    report(&problems);
}

#[test]
fn the_drawing_names_every_product_crate() {
    let words = drawing();
    let problems: Vec<String> = members()
        .into_iter()
        .filter(|(name, _)| name != NOT_DRAWN && !words.contains(name))
        .map(|(name, m)| {
            format!("the drawing under the crate table does not name `{name}` ({}): draw it with its arrows", m.dir)
        })
        .collect();
    report(&problems);
}

/// The readers above find what they look for: a table of every member, a cell with crates in
/// it and a drawing.
#[test]
fn the_page_is_read_as_written() {
    let rows = rows();
    assert!(rows.len() >= members().len(), "{PAGE}: the crate table's rows were not found");
    assert!(rows.iter().any(|(_, deps)| deps.contains("datarig-core")), "{PAGE}: no \"Depends on\" cell was read");
    assert!(drawing().contains("datarig-core"), "{PAGE}: the drawing was not read");
    assert_eq!(crate_names("`datarig-core` + rusqlite, `x` and `datarig-tls`"), {
        let mut want = BTreeSet::new();
        want.insert("datarig-core".to_string());
        want.insert("datarig-tls".to_string());
        want
    });
}
