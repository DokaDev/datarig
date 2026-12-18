//! The plan of an export of several tables of one schema, asked for from the explorer: which
//! tables and views are listed and which of them start ticked ([`preselect`]), the tables left
//! out because another ticked table's read has their rows already ([`untick_children`]), and the
//! name of each table's file ([`file_names`]). Pure functions over what the explorer and the
//! metadata session read; nothing here reads the server or the disk.

use crate::driver::{Children, SchemaObjects};
use std::collections::{HashMap, HashSet};

/// What the explorer's cursor was on when the export was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chosen<'a> {
    /// One table, view, materialised view or foreign table, by name.
    Object(&'a str),
    /// The Tables group of the schema.
    Tables,
    /// The Views group of the schema.
    Views,
    /// The schema itself (on MySQL and MariaDB, a database).
    Schema,
}

/// What a relation listed for an export is, as far as it is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Table,
    View,
    Materialized,
    Foreign,
    /// A table split into partitions: a read of it reads theirs.
    Partitioned,
    /// A partition of this table of the schema, or a table that inherits from it: a read of that
    /// table reads its rows too.
    PartOf(String),
}

/// A table or view of the schema, as listed for an export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    /// The server's estimate of its rows; `None` when there is none (a view, never analysed).
    pub rows: Option<u64>,
    /// It is exported.
    pub ticked: bool,
}

/// Every table, then every view, of the schema as listed in `objects`, each in the listing's
/// order, ticked as chosen: the one object; the tables of the Tables group; the views (with the
/// materialised ones) of the Views group; the tables of a schema, its views listed but not
/// ticked. A view's kind says whether it is materialised; a table's is [`Kind::Table`] until
/// more is known of it.
pub fn preselect(chosen: Chosen<'_>, objects: &SchemaObjects) -> Vec<Entry> {
    let rows = |name: &str| objects.stats.get(name).and_then(|s| s.rows);
    let tables = objects.tables.iter().map(|name| Entry {
        name: name.clone(),
        kind: Kind::Table,
        rows: rows(name),
        ticked: match chosen {
            Chosen::Object(o) => o == name,
            Chosen::Tables | Chosen::Schema => true,
            Chosen::Views => false,
        },
    });
    let views = objects.views.iter().map(|name| Entry {
        name: name.clone(),
        kind: if objects.materialized.contains(name) { Kind::Materialized } else { Kind::View },
        rows: rows(name),
        ticked: match chosen {
            Chosen::Object(o) => o == name,
            Chosen::Views => true,
            Chosen::Tables | Chosen::Schema => false,
        },
    });
    tables.chain(views).collect()
}

/// A table left out of an export because the read of a ticked table has its rows
/// ([`untick_children`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOut {
    pub name: String,
    /// The ticked table whose read has its rows: the nearest of them.
    pub with: String,
}

/// Mark each entry that is a partition, or inherits from a table, with its parent ([`Kind::PartOf`],
/// the nearest in `children`), and untick those whose rows a ticked entry's read has already
/// (a ticked parent, or a ticked table further up): written once, in that table's file. Which
/// entries were ticked is taken as it was before any is unticked, so a grandchild of a ticked
/// table is left out whether its parent was ticked or not. The entries left out, in the
/// listing's order.
pub fn untick_children(entries: &mut [Entry], children: &Children) -> Vec<LeftOut> {
    let ticked: HashSet<String> = entries.iter().filter(|e| e.ticked).map(|e| e.name.clone()).collect();
    let mut out = Vec::new();
    for e in entries.iter_mut() {
        let Some(parents) = children.get(&e.name) else { continue };
        if let Some(parent) = parents.first() {
            e.kind = Kind::PartOf(parent.clone());
        }
        if e.ticked
            && let Some(with) = parents.iter().find(|p| ticked.contains(*p))
        {
            e.ticked = false;
            out.push(LeftOut { name: e.name.clone(), with: with.clone() });
        }
    }
    out
}

/// The most bytes a file name's stem (the name before `.<ext>`) has: a longer one is cut.
pub const MAX_STEM_BYTES: usize = 120;

/// The name of a table's file in the folder of an export ([`file_names`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileName {
    pub name: String,
    /// It is not the table's name (with its schema, when asked) and the extension: it had to
    /// change, and the user is told.
    pub changed: bool,
}

/// The file name of each of `tables`, in their order: `<table>.<ext>`, or with `schema`
/// `<schema>.<table>.<ext>`, made a name every file system of macOS, Linux and Windows takes
/// and no two the same:
/// - `/ \ : * ? " < > |` and control characters become `_`, as does a dot or a space that
///   ends the name (a name of dots only, `..`, is then no path of its own); an empty name is `_`;
/// - a name whose first part (up to its first dot) is a Windows device name (`CON`, `NUL`,
///   `COM1`, … in any case) gets a `_` after that part (`con.txt` is `con_.txt`);
/// - a stem over [`MAX_STEM_BYTES`] bytes is cut on a character boundary and gets `~` and a
///   short hash of the whole name (the same on every build), so two long names that start
///   alike stay apart;
/// - names that are the same without case (macOS and Windows file systems ignore it) get
///   `~2`, `~3`, … after the stem in the listing's order, the first keeping its own, and never
///   one another name of the list has.
///
/// Names are compared in Unicode lowercase only: core has no normaliser among its dependencies,
/// so two names that differ only in their Unicode normal form are not seen as the same.
pub fn file_names(schema: Option<&str>, tables: &[impl AsRef<str>], ext: &str) -> Vec<FileName> {
    let stems: Vec<(String, String)> = tables
        .iter()
        .map(|t| {
            let t = t.as_ref();
            let (whole, stem) = match schema {
                Some(s) => (format!("{s}.{t}"), format!("{}.{}", clean(s), clean(t))),
                None => (t.to_string(), clean(t)),
            };
            let stem = cut(&not_device(stem), &whole);
            (whole, stem)
        })
        .collect();
    let key = |s: &str| s.to_lowercase();
    let mut taken: HashSet<String> = stems.iter().map(|(_, s)| key(s)).collect();
    let mut first: HashMap<String, usize> = HashMap::new();
    stems
        .iter()
        .enumerate()
        .map(|(i, (whole, stem))| {
            let mut stem = stem.clone();
            if *first.entry(key(&stem)).or_insert(i) != i {
                stem = (2u64..)
                    .map(|n| fit(&stem, &format!("~{n}")))
                    .find(|s| !taken.contains(&key(s)))
                    .unwrap_or_default();
                taken.insert(key(&stem));
            }
            FileName { changed: stem != *whole, name: format!("{stem}.{ext}") }
        })
        .collect()
}

/// `name` with the characters a file name may not have on one of the systems as `_`.
fn clean(name: &str) -> String {
    let mut out: Vec<char> =
        name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    for c in out.iter_mut().rev() {
        if *c != '.' && *c != ' ' {
            break;
        }
        *c = '_';
    }
    if out.is_empty() { "_".to_string() } else { out.into_iter().collect() }
}

/// Windows' device names: a file named so (with any extension) is the device.
const DEVICES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8",
    "LPT9", "LPT¹", "LPT²", "LPT³",
];

/// `stem` with a `_` after its first part when that part is a device name (Windows ignores
/// spaces after it).
fn not_device(stem: String) -> String {
    let end = stem.find('.').unwrap_or(stem.len());
    let part = stem[..end].trim_end_matches(' ');
    if DEVICES.iter().any(|d| d.eq_ignore_ascii_case(part)) {
        format!("{}_{}", &stem[..end], &stem[end..])
    } else {
        stem
    }
}

/// `stem` cut to [`MAX_STEM_BYTES`] with `~` and a hash of `whole` when it is longer.
fn cut(stem: &str, whole: &str) -> String {
    if stem.len() <= MAX_STEM_BYTES {
        return stem.to_string();
    }
    let hash = crate::textfile::hash(whole.as_bytes()) & 0xffff_ffff;
    fit(stem, &format!("~{hash:08x}"))
}

/// `stem` and `suffix`, `stem` cut on a character boundary so both fit in [`MAX_STEM_BYTES`].
fn fit(stem: &str, suffix: &str) -> String {
    let room = MAX_STEM_BYTES.saturating_sub(suffix.len());
    let mut end = stem.len().min(room);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &stem[..end])
}

#[cfg(test)]
mod tests;
