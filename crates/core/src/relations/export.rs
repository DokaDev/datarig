//! The links of a [`Graph`] as text: Mermaid's `erDiagram` and D2's SQL tables. Pure: the
//! catalogue, the graph and the column types already read go in, the text and its counts come
//! out; nothing is sent to the server.
//!
//! Mermaid: an entity per table named `"schema.table"`; an attribute per column as `type name`
//! and its keys (`PK`, `FK`, `UK`). A type of more than one word (`timestamp with time zone`,
//! `decimal(12,2)`) is written as its first word, the whole type in the attribute's comment, with
//! "may be NULL" and the column's own name when Mermaid cannot take it as it is. A relationship
//! per link from the parent to the child, its ends from the link's [`Multiplicity`](super::Multiplicity),
//! named by the constraint (by the child's columns when the engine names none). A `"` is written
//! as `'`: Mermaid's ER diagrams cannot hold one inside their quotes.
//!
//! D2: a container per schema, a `sql-table` per table, a row per column with its type and
//! constraints (`primary-key`, `foreign-key`, `unique`: the names of D2 0.10 and later), and an
//! edge per column pair of each link (so each lands on its row). A key that is not a plain word,
//! or is one of D2's own words, is quoted.
//!
//! A column whose type was not read is written with the type [`NO_TYPE`], and the file says how
//! many tables that is in a comment at its top. A table a link names that the keys do not hold
//! is a box with only the columns the links name, and a comment that says why.

use super::{Card, Graph, Node, Stub};
use crate::driver::keys::{KeyCatalog, LinkTarget, Links, NameRule};
use crate::sql::complete::Catalog;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The type written for a column whose type was not read (never a guess).
pub const NO_TYPE: &str = "unknown";
/// The most links Mermaid draws with its default configuration (`maxEdges`).
pub const MERMAID_MAX_EDGES: usize = 500;
/// The longest text Mermaid draws with its default configuration (`maxTextSize`), in its
/// own units ([`mermaid_length`]).
pub const MERMAID_MAX_TEXT: usize = 50_000;

/// Which tables an export holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The table of this id and every table one link away, with the links between them.
    Around(u32),
    /// The tables of this schema, their links and the tables at the other end of those.
    Schema(String),
    /// Every table of the catalogue and every link.
    Every,
}

/// Which columns of each table an export writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Columns {
    Every,
    /// The primary, foreign and unique key columns, and the columns a link names.
    Keys,
    /// None: the tables' names only.
    Names,
}

/// The column types read for completion, by table: a table whose columns were not read is not
/// there.
#[derive(Clone, Debug, Default)]
pub struct Types {
    rule: NameRule,
    tables: HashMap<(String, String), HashMap<String, String>>,
}

impl Types {
    /// The types of the tables of `c` whose columns were read, their names compared by `rule`.
    pub fn from_catalog(c: &Catalog, rule: NameRule) -> Types {
        let tables = c
            .relations
            .iter()
            .filter(|r| !r.columns.is_empty())
            .map(|r| {
                let columns = r.columns.iter().map(|c| (c.name.clone(), c.type_name.clone())).collect();
                ((rule.table_key(&r.schema), rule.table_key(&r.name)), columns)
            })
            .collect();
        Types { rule, tables }
    }

    fn table(&self, schema: &str, name: &str) -> Option<&HashMap<String, String>> {
        self.tables.get(&(self.rule.table_key(schema), self.rule.table_key(name)))
    }
}

/// What an export holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Tables of the catalogue.
    pub tables: usize,
    pub links: usize,
    /// Tables a link names that the catalogue does not hold (stubs).
    pub stubs: usize,
    /// Tables with a column written with [`NO_TYPE`].
    pub untyped: usize,
}

/// An export's text and what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagram {
    pub text: String,
    pub counts: Counts,
}

/// The length of `text` as Mermaid measures it against `maxTextSize` (UTF-16 units).
pub fn mermaid_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Whether Mermaid, with its default limits, refuses a diagram of `links` links and `length`
/// units of text.
pub fn over_mermaid_limits(links: usize, length: usize) -> bool {
    links > MERMAID_MAX_EDGES || length > MERMAID_MAX_TEXT
}

/// Mermaid `text` as a Markdown file: one fenced `mermaid` block.
pub fn markdown(text: &str) -> String {
    format!("```mermaid\n{text}```\n")
}

/// A column as written.
struct Row {
    name: String,
    /// `None`: not read.
    ty: Option<String>,
    pk: bool,
    fk: bool,
    uk: bool,
    nullable: bool,
}

/// A table, or a stub, as written.
struct Entity {
    /// Its schema (`None`: a table known only by its id, its name unknown).
    schema: Option<String>,
    name: String,
    /// Why a stub is one.
    note: Option<&'static str>,
    rows: Vec<Row>,
}

impl Entity {
    fn label(&self) -> String {
        match &self.schema {
            Some(s) => format!("{s}.{}", self.name),
            None => self.name.clone(),
        }
    }
}

/// A link as written: the entities at its ends (indexes), its ends' counts, its name and its
/// column pairs (child, parent), a name `None` where the keys do not hold it.
struct Line {
    parent: usize,
    child: usize,
    parent_card: Card,
    child_card: Card,
    label: String,
    pairs: Vec<(Option<String>, Option<String>)>,
}

struct Model {
    entities: Vec<Entity>,
    lines: Vec<Line>,
    counts: Counts,
}

/// The tables `scope` holds and the edges between them, in the graph's order.
fn pick(k: &KeyCatalog, g: &Graph, scope: &Scope) -> (Vec<Node>, Vec<usize>) {
    let tables = |f: &dyn Fn(&str) -> bool| -> Vec<Node> {
        k.tables()
            .filter(|(_, t)| t.partition_of.is_none() && !t.view && f(&t.schema))
            .map(|(id, _)| Node::Table(id))
            .collect()
    };
    let (base, both_ends) = match scope {
        Scope::Around(id) => {
            let n = g.neighbourhood(*id);
            let mut nodes = vec![g.node_of(*id)];
            nodes.extend(n.neighbours);
            (nodes, true)
        }
        Scope::Schema(s) => (tables(&|schema| k.names().same_table(schema, s)), false),
        Scope::Every => (tables(&|_| true), false),
    };
    let inside: HashSet<Node> = base.iter().copied().collect();
    let edges: Vec<usize> = (0..g.edges().len())
        .filter(|&i| {
            let e = &g.edges()[i];
            let (a, b) = (inside.contains(&e.from), inside.contains(&e.to));
            if both_ends { a && b } else { a || b }
        })
        .collect();
    let mut nodes = base;
    let mut seen = inside;
    for &i in &edges {
        for n in [g.edges()[i].from, g.edges()[i].to] {
            if seen.insert(n) {
                nodes.push(n);
            }
        }
    }
    (nodes, edges)
}

fn model(k: &KeyCatalog, g: &Graph, scope: &Scope, columns: Columns, types: &Types) -> Model {
    let Links::Read(links) = k.links() else {
        return Model { entities: Vec::new(), lines: Vec::new(), counts: Counts::default() };
    };
    let (nodes, edges) = pick(k, g, scope);
    let mut nodes: Vec<(Node, Entity)> = nodes
        .into_iter()
        .map(|n| {
            let (schema, name, note) = match n {
                Node::Table(id) => match k.table(id) {
                    Some(t) => (Some(t.schema.clone()), t.name.clone(), None),
                    None => (None, format!("table #{id}"), Some("a table you cannot see")),
                },
                Node::Stub(s) => match g.stub(s) {
                    Some(Stub::Missing { schema, table }) => (Some(schema.clone()), table.clone(), Some("missing")),
                    Some(Stub::MissingOrUnseen { schema, table }) => {
                        (Some(schema.clone()), table.clone(), Some("missing, or you cannot see it"))
                    }
                    Some(Stub::Unseen { id }) => (None, format!("table #{id}"), Some("a table you cannot see")),
                    None => (None, format!("table #{s}"), Some("a table you cannot see")),
                },
            };
            (n, Entity { schema, name, note, rows: Vec::new() })
        })
        .collect();
    // Tables by schema and name, then the stubs by name.
    nodes.sort_by(|(_, a), (_, b)| (a.note.is_some(), &a.schema, &a.name).cmp(&(b.note.is_some(), &b.schema, &b.name)));
    let at: HashMap<Node, usize> = nodes.iter().enumerate().map(|(i, (n, _))| (*n, i)).collect();
    // The columns each link names, by node and name.
    let mut named: HashMap<Node, Vec<String>> = HashMap::new();
    let mut lines = Vec::new();
    for &i in &edges {
        let e = &g.edges()[i];
        let link = &links[e.link];
        let child_names: Vec<Option<String>> = link
            .columns
            .iter()
            .map(|n| k.table(link.table).and_then(|t| t.columns.get(n)).map(|c| c.name.clone()))
            .collect();
        let parent_names: Vec<Option<String>> = match &link.target {
            LinkTarget::Id { table, columns } => {
                columns.iter().map(|n| k.table(*table).and_then(|t| t.columns.get(n)).map(|c| c.name.clone())).collect()
            }
            LinkTarget::Named { columns, .. } => columns.iter().cloned().map(Some).collect(),
        };
        for (node, names) in [(e.from, &child_names), (e.to, &parent_names)] {
            let list = named.entry(node).or_default();
            for n in names.iter().flatten() {
                if !list.contains(n) {
                    list.push(n.clone());
                }
            }
        }
        let label = link.name.clone().unwrap_or_else(|| {
            let table = k.table(link.table).map_or_else(|| format!("table #{}", link.table), |t| t.name.clone());
            let cols: Vec<String> = child_names.iter().map(|c| c.clone().unwrap_or_else(|| "?".into())).collect();
            format!("{table}.{}", cols.join(", "))
        });
        lines.push(Line {
            parent: at[&e.to],
            child: at[&e.from],
            parent_card: e.multiplicity.parent,
            child_card: e.multiplicity.child,
            label,
            pairs: child_names.into_iter().zip(parent_names).collect(),
        });
    }
    let mut counts = Counts { links: lines.len(), ..Counts::default() };
    for (node, entity) in &mut nodes {
        let linked = named.get(node).map(Vec::as_slice).unwrap_or_default();
        let table = match node {
            Node::Table(id) => k.table(*id),
            Node::Stub(_) => None,
        };
        let Some(t) = table else {
            counts.stubs += 1;
            if columns != Columns::Names {
                entity.rows = linked
                    .iter()
                    .map(|n| Row { name: n.clone(), ty: None, pk: false, fk: false, uk: false, nullable: false })
                    .collect();
            }
            continue;
        };
        counts.tables += 1;
        if columns == Columns::Names {
            continue;
        }
        let typed = types.table(&t.schema, &t.name);
        let ty =
            |name: &str| typed.and_then(|m| types.rule.column(m.iter().map(|(n, t)| (n.as_str(), t)), name)).cloned();
        entity.rows = t
            .columns
            .values()
            .filter(|c| columns == Columns::Every || c.marks.any() || linked.contains(&c.name))
            .map(|c| Row {
                name: c.name.clone(),
                ty: ty(&c.name),
                pk: c.marks.pk,
                fk: c.marks.fk,
                uk: c.marks.unique,
                nullable: c.not_null == Some(false),
            })
            .collect();
        if entity.rows.iter().any(|r| r.ty.is_none()) {
            counts.untyped += 1;
        }
    }
    Model { entities: nodes.into_iter().map(|(_, e)| e).collect(), lines, counts }
}

/// The note at the top of a file whose columns are not all typed.
fn untyped_note(counts: &Counts) -> Option<String> {
    let n = counts.untyped;
    (n > 0).then(|| {
        let tables = if n == 1 { "1 table".to_string() } else { format!("{n} tables") };
        format!("Column types were not loaded for {tables}: their columns show the type {NO_TYPE}.")
    })
}

/// Text of a name, a label or a comment as Mermaid takes it inside quotes: Mermaid's ER
/// diagrams have no way to write a double quote there (its entity codes are a flowchart's), so
/// one is written as a single quote; a control character as a space.
fn mermaid_text(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().replace('"', "'")
}

/// An attribute's name as Mermaid takes it unquoted (letters, digits, `_` and `-`, a letter or
/// `_` first), and whether it had to change.
fn mermaid_name(name: &str) -> (String, bool) {
    let mut out: String =
        name.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if !out.starts_with(|c: char| c.is_alphabetic() || c == '_') {
        out.insert(0, '_');
    }
    let changed = out != name;
    (out, changed)
}

/// A type as Mermaid's one word: its first word when that is letters, digits and `_` from a
/// letter; and whether the whole type is more than that word.
fn mermaid_type(ty: &str) -> (String, bool) {
    let ty = ty.trim();
    let word: String = ty.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    if word.starts_with(|c: char| c.is_ascii_alphabetic()) {
        let more = word != ty;
        (word, more)
    } else {
        (NO_TYPE.to_string(), !ty.is_empty())
    }
}

fn mermaid_ends(parent: Card, child: Card) -> (&'static str, &'static str) {
    let p = match parent {
        Card::One => "||",
        Card::ZeroOrOne => "|o",
        Card::Many => "}o",
    };
    let c = match child {
        Card::One => "||",
        Card::ZeroOrOne => "o|",
        Card::Many => "o{",
    };
    (p, c)
}

/// The links of `scope` as a Mermaid `erDiagram`.
pub fn mermaid(k: &KeyCatalog, g: &Graph, scope: &Scope, columns: Columns, types: &Types) -> Diagram {
    let m = model(k, g, scope, columns, types);
    let mut out = String::from("erDiagram\n");
    if let Some(note) = untyped_note(&m.counts) {
        out.push_str(&format!("  %% {note}\n"));
    }
    out.push_str("  direction LR\n");
    let name = |e: &Entity| format!("\"{}\"", mermaid_text(&e.label()));
    for e in &m.entities {
        if let Some(note) = e.note {
            out.push_str(&format!("  %% {}: {note}\n", mermaid_text(&e.label())));
        }
        if e.rows.is_empty() {
            out.push_str(&format!("  {}\n", name(e)));
            continue;
        }
        out.push_str(&format!("  {} {{\n", name(e)));
        for r in &e.rows {
            let (attr, renamed) = mermaid_name(&r.name);
            let (ty, more) = match &r.ty {
                Some(t) => mermaid_type(t),
                None => (NO_TYPE.to_string(), false),
            };
            let mut line = format!("    {ty} {attr}");
            let keys: Vec<&str> =
                [(r.pk, "PK"), (r.fk, "FK"), (r.uk, "UK")].iter().filter(|k| k.0).map(|k| k.1).collect();
            if !keys.is_empty() {
                line.push(' ');
                line.push_str(&keys.join(", "));
            }
            let mut comment = Vec::new();
            if renamed {
                comment.push(format!("column {}", r.name));
            }
            if more && let Some(t) = &r.ty {
                comment.push(t.trim().to_string());
            }
            if r.nullable {
                comment.push("may be NULL".to_string());
            }
            if !comment.is_empty() {
                line.push_str(&format!(" \"{}\"", mermaid_text(&comment.join("; "))));
            }
            out.push_str(&line);
            out.push('\n');
        }
        out.push_str("  }\n");
    }
    for l in &m.lines {
        let (p, c) = mermaid_ends(l.parent_card, l.child_card);
        let (parent, child) = (name(&m.entities[l.parent]), name(&m.entities[l.child]));
        out.push_str(&format!("  {parent} {p}--{c} {child} : \"{}\"\n", mermaid_text(&l.label)));
    }
    Diagram { text: out, counts: m.counts }
}

/// D2's own words, which a key names only in quotes.
const D2_WORDS: &[&str] = &[
    "label",
    "shape",
    "style",
    "icon",
    "near",
    "width",
    "height",
    "top",
    "left",
    "link",
    "tooltip",
    "constraint",
    "direction",
    "class",
    "classes",
    "vars",
    "layers",
    "scenarios",
    "steps",
    "source-arrowhead",
    "target-arrowhead",
    "grid-rows",
    "grid-columns",
    "grid-gap",
    "vertical-gap",
    "horizontal-gap",
    "null",
    "_",
];

/// `s` in D2's double quotes (a control character as a space).
fn d2_quoted(s: &str) -> String {
    let body: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!("\"{body}\"")
}

/// A key as D2 reads it: a plain word as it is, anything else quoted.
fn d2_key(s: &str) -> String {
    let plain = s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !D2_WORDS.iter().any(|w| w.eq_ignore_ascii_case(s));
    if plain { s.to_string() } else { d2_quoted(s) }
}

/// A value (a type, a label) as D2 reads it: words of letters, digits and `_` as they are,
/// anything else quoted.
fn d2_value(s: &str) -> String {
    let plain = !s.is_empty()
        && s.trim() == s
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ')
        && !s.eq_ignore_ascii_case("null");
    if plain { s.to_string() } else { d2_quoted(s) }
}

/// The links of `scope` as D2 SQL tables, a container per schema.
pub fn d2(k: &KeyCatalog, g: &Graph, scope: &Scope, columns: Columns, types: &Types) -> Diagram {
    let m = model(k, g, scope, columns, types);
    let mut out = String::new();
    if let Some(note) = untyped_note(&m.counts) {
        out.push_str(&format!("# {note}\n"));
    }
    out.push_str("direction: right\n");
    let table = |e: &Entity, indent: &str, out: &mut String| {
        if let Some(note) = e.note {
            out.push_str(&format!("{indent}# {}: {note}\n", e.label().replace(['\n', '\r'], " ")));
        }
        out.push_str(&format!("{indent}{}: {{\n{indent}  shape: sql-table\n", d2_key(&e.name)));
        for r in &e.rows {
            let ty = d2_value(r.ty.as_deref().map(str::trim).unwrap_or(NO_TYPE));
            let marks: Vec<&str> = [(r.pk, "primary-key"), (r.fk, "foreign-key"), (r.uk, "unique")]
                .iter()
                .filter(|m| m.0)
                .map(|m| m.1)
                .collect();
            let constraint = match marks.as_slice() {
                [] => String::new(),
                [one] => format!(" {{constraint: {one}}}"),
                many => format!(" {{constraint: [{}]}}", many.join("; ")),
            };
            out.push_str(&format!("{indent}  {}: {ty}{constraint}\n", d2_key(&r.name)));
        }
        out.push_str(&format!("{indent}}}\n"));
    };
    let mut schemas: BTreeMap<&str, Vec<&Entity>> = BTreeMap::new();
    for e in &m.entities {
        match &e.schema {
            Some(s) => schemas.entry(s.as_str()).or_default().push(e),
            None => table(e, "", &mut out),
        }
    }
    for (schema, tables) in schemas {
        out.push_str(&format!("{}: {{\n", d2_key(schema)));
        for e in tables {
            table(e, "  ", &mut out);
        }
        out.push_str("}\n");
    }
    let path = |e: &Entity, column: Option<&String>| {
        let mut parts: Vec<String> = e.schema.iter().map(|s| d2_key(s)).collect();
        parts.push(d2_key(&e.name));
        parts.extend(column.map(|c| d2_key(c)));
        parts.join(".")
    };
    for l in &m.lines {
        let (parent, child) = (&m.entities[l.parent], &m.entities[l.child]);
        let label = d2_value(&l.label);
        let by_column = columns != Columns::Names && l.pairs.iter().all(|(c, p)| c.is_some() && p.is_some());
        if by_column {
            for (c, p) in &l.pairs {
                out.push_str(&format!("{} -> {}: {label}\n", path(child, c.as_ref()), path(parent, p.as_ref())));
            }
        } else {
            out.push_str(&format!("{} -> {}: {label}\n", path(child, None), path(parent, None)));
        }
    }
    Diagram { text: out, counts: m.counts }
}

#[cfg(test)]
mod tests;
