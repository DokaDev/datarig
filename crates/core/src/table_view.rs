//! `<state>/table-view.toml`: how each table's grid is shown, as far as it is not its query:
//! the columns hidden from it, the order they are shown in, and whether its invisible columns
//! (those `SELECT *` leaves out, MySQL's and MariaDB's `INVISIBLE`) are read too. Hidden columns
//! and the order are a view only: what is hidden is still read, and neither is ever in a query.
//! All follow the table into any new tab. Written with mode 0600 on Unix, as the filter history is.
//!
//! A table is named as the filter history names it ([`TableKey`]). Each keeps the names of its
//! hidden columns (at most [`NAMES`]; names, not places, so a column added or dropped leaves
//! the others as they were), those of its columns as shown (`order`, written only when it is not
//! the query's; a table of more than [`NAMES`] columns keeps none), whether its invisible columns
//! were chosen (`invisible = true`, written only then) and when they last changed (Unix seconds). At most [`TABLES`]
//! tables are kept, the one changed longest ago goes first, and the file stays under
//! [`FILE_BUDGET`] the same way. A name longer than [`NAME_MAX_BYTES`] is not kept.
//!
//! ```toml
//! version = 1
//!
//! [[tables]]
//! profile = "3f0b8f5e-…"
//! database = "shop"
//! schema = "public"
//! table = "orders"
//! hidden = ["memo", "shipping"]
//! order = ["status", "id", "total", "memo", "shipping"]
//! used = 1762790400
//! ```
//!
//! The version written says what the file holds: 3 when a table has an order, else 2 when one
//! chose its invisible columns, else 1. A build that does not know what is in it so says that the
//! file is newer rather than reading it without; once the last order is taken back, an earlier
//! build reads the file again.
//!
//! A file that is not there holds nothing hidden. A file that is there but cannot be read, is
//! not this shape, was written by a newer version, is larger than [`READ_MAX`] or is anything
//! else than a plain file (a symbolic link too, never followed) is [`Unreadable`]: never taken
//! for an empty view, and never written over.

pub use crate::filter_history::{TableKey, Unreadable};
use crate::fsutil::is_plain_file;
use crate::profile::ProfileId;
use std::io::{self, Read};
use std::path::Path;

/// The file's name, in the state directory.
pub const FILE: &str = "table-view.toml";

/// The newest file format this build reads and writes: a table's `order`. Versions 1 and 2 are
/// read too, and written while no table has one ([`VERSION_INVISIBLE`]).
pub const VERSION: i64 = 3;

/// The file format that came with the choice of a table's invisible columns.
const VERSION_INVISIBLE: i64 = 2;

/// The tables kept.
pub const TABLES: usize = 500;

/// The hidden columns kept per table, and the most columns a table's order is kept of.
pub const NAMES: usize = 1000;

/// A column's (or the table's) name longer than this (bytes) is not kept, and a file holding
/// one is not read.
pub const NAME_MAX_BYTES: usize = 4096;

/// The file written stays under this size: the tables changed longest ago are left out.
pub const FILE_BUDGET: usize = 1 << 20;

/// A file larger than this is not read.
pub const READ_MAX: u64 = 4 << 20;

/// The view of one table.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Table {
    key: TableKey,
    /// The hidden columns' names, in the order they were hidden, each once.
    hidden: Vec<String>,
    /// Its columns' names as shown, each once (none: the query's order).
    order: Vec<String>,
    /// Its invisible columns are read too (chosen; off by default).
    invisible: bool,
    /// When they last changed, in Unix seconds.
    used: i64,
}

impl Table {
    /// Whether it has a view of its own to keep.
    fn kept(&self) -> bool {
        !self.hidden.is_empty() || !self.order.is_empty() || self.invisible
    }
}

/// Whether `order` can be kept whole in the file (at most [`NAMES`] columns, each name at most
/// [`NAME_MAX_BYTES`] long): a part of one would show the others in another place.
pub fn keeps_order(order: &[String]) -> bool {
    order.len() <= NAMES && order.iter().all(|n| n.len() <= NAME_MAX_BYTES)
}

/// The places of a result's `columns` (in the query's order) on screen, as `order` has them: by
/// place, the column there. A name of `order` that is none of them is passed over. A column it
/// does not name (added since, or read only now) goes right after the one before it in the query,
/// the first one to the front.
pub fn placed(order: &[String], columns: &[&str]) -> Vec<usize> {
    let mut at: Vec<usize> = Vec::with_capacity(columns.len());
    let mut has = vec![false; columns.len()];
    let mut by_name: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (i, c) in columns.iter().enumerate() {
        by_name.entry(c).or_insert(i);
    }
    for n in order {
        if let Some(&i) = by_name.get(n.as_str())
            && !has[i]
        {
            has[i] = true;
            at.push(i);
        }
    }
    for (i, _) in has.iter().enumerate().filter(|(_, named)| !**named) {
        let after = i.checked_sub(1).and_then(|p| at.iter().position(|&c| c == p));
        at.insert(after.map_or(0, |p| p + 1), i);
    }
    at
}

/// The order to keep of `columns` (a result's, in the query's order) shown as `at` has them (by
/// place, the column there), instead of `before`: none when that is the query's order. A name of
/// `before` that is none of them (an invisible column not read now) keeps its place after the one
/// before it, so that it is there when it is read again.
pub fn order_of(at: &[usize], columns: &[&str], before: &[String]) -> Vec<String> {
    if at.iter().enumerate().all(|(place, &c)| place == c) {
        return Vec::new();
    }
    let mut order: Vec<String> = at.iter().filter_map(|&c| columns.get(c)).map(|n| n.to_string()).collect();
    for (i, n) in before.iter().enumerate() {
        if !order.contains(n) {
            let after = i.checked_sub(1).and_then(|p| order.iter().position(|o| *o == before[p]));
            order.insert(after.map_or(0, |p| p + 1), n.clone());
        }
    }
    order
}

/// What the file holds: each table's view, the one changed last first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableView {
    tables: Vec<Table>,
}

impl TableView {
    /// The names of `key`'s hidden columns (none: every column shown).
    pub fn hidden(&self, key: &TableKey) -> &[String] {
        self.tables.iter().find(|t| t.key == *key).map_or(&[], |t| t.hidden.as_slice())
    }

    /// Whether `key`'s invisible columns were chosen: its reads name them after `*` (off by
    /// default).
    pub fn invisible(&self, key: &TableKey) -> bool {
        self.tables.iter().any(|t| t.key == *key && t.invisible)
    }

    /// The names of `key`'s columns in the order they are shown (none: the query's order).
    pub fn order(&self, key: &TableKey) -> &[String] {
        self.tables.iter().find(|t| t.key == *key).map_or(&[], |t| t.order.as_slice())
    }

    /// How many tables have a view of their own kept.
    pub fn table_count(&self) -> usize {
        self.tables.len()
    }

    /// Whether `key`'s invisible columns are read becomes `on`, at `now`
    /// ([`TableView::change`]). Whether it changed.
    pub fn set_invisible(&mut self, key: TableKey, on: bool, now: i64) -> bool {
        self.change(key, now, |t| t.invisible = on)
    }

    /// `key`'s hidden columns become `hidden` at `now` ([`TableView::change`]). A name met twice
    /// is kept once; names longer than [`NAME_MAX_BYTES`] and those past [`NAMES`] are not kept.
    /// Whether what is kept differs from what was.
    pub fn set(&mut self, key: TableKey, hidden: &[String], now: i64) -> bool {
        let mut names: Vec<String> = Vec::new();
        for n in hidden {
            if n.len() <= NAME_MAX_BYTES && !names.contains(n) && names.len() < NAMES {
                names.push(n.clone());
            }
        }
        self.change(key, now, |t| t.hidden = names)
    }

    /// `key`'s columns are shown in `order` (none: the query's) at `now` ([`TableView::change`]).
    /// An order that cannot be kept whole ([`keeps_order`]) is not kept: the query's is. Whether
    /// what is kept differs from what was.
    pub fn set_order(&mut self, key: TableKey, order: &[String], now: i64) -> bool {
        let order = if keeps_order(order) { order.to_vec() } else { Vec::new() };
        self.change(key, now, |t| t.order = order)
    }

    /// Change what is kept of `key` at `now`: the table moves to the front, and one with nothing
    /// of its own left is dropped. Nothing is kept of a table whose names are too long. Whether
    /// what is kept differs from what was (when not, the table keeps its place).
    fn change(&mut self, key: TableKey, now: i64, how: impl FnOnce(&mut Table)) -> bool {
        let at = self.tables.iter().position(|t| t.key == key);
        let before = at.map(|i| self.tables[i].clone());
        let mut table =
            before.clone().unwrap_or(Table { key, hidden: Vec::new(), order: Vec::new(), invisible: false, used: now });
        how(&mut table);
        let too_long =
            [&table.key.database, &table.key.schema, &table.key.table].iter().any(|t| t.len() > NAME_MAX_BYTES);
        let table = Some(table).filter(|t| t.kept() && !too_long);
        if table == before {
            return false;
        }
        if let Some(i) = at {
            self.tables.remove(i);
        }
        if let Some(t) = table {
            self.tables.insert(0, Table { used: now, ..t });
            self.tables.truncate(TABLES);
        }
        true
    }

    /// Of the columns `key`'s view names (hidden, and in its order), keep only those `columns`
    /// names (an authoritative list of the table's columns: a name not in it is no column of the
    /// table any more). Whether any was dropped. The table keeps its place.
    pub fn prune(&mut self, key: &TableKey, columns: &[&str]) -> bool {
        let Some(i) = self.tables.iter().position(|t| t.key == *key) else { return false };
        let t = &mut self.tables[i];
        let before = t.hidden.len() + t.order.len();
        t.hidden.retain(|n| columns.contains(&n.as_str()));
        t.order.retain(|n| columns.contains(&n.as_str()));
        let dropped = t.hidden.len() + t.order.len() != before;
        if !t.kept() {
            self.tables.remove(i);
        }
        dropped
    }

    /// The file's text, never larger than [`FILE_BUDGET`]: tables added whole, the one changed
    /// last first, while they fit.
    pub fn to_toml(&self) -> String {
        let version = match &self.tables {
            t if t.iter().any(|t| !t.order.is_empty()) => VERSION,
            t if t.iter().any(|t| t.invisible) => VERSION_INVISIBLE,
            _ => 1,
        };
        let mut out = format!("version = {version}\n");
        for t in &self.tables {
            let part = table_text(t);
            if out.len() + part.len() > FILE_BUDGET {
                break;
            }
            out.push_str(&part);
        }
        out
    }
}

/// One table of the file as text.
fn table_text(t: &Table) -> String {
    let s = |v: &str| toml_edit::Value::from(v).to_string();
    let names = |of: &[String]| of.iter().map(|n| s(n)).collect::<Vec<_>>().join(", ");
    let order = if t.order.is_empty() { String::new() } else { format!("order = [{}]\n", names(&t.order)) };
    format!(
        "\n[[tables]]\nprofile = {}\ndatabase = {}\nschema = {}\ntable = {}\nhidden = [{}]\n{order}{}used = {}\n",
        s(&t.key.profile.to_string()),
        s(&t.key.database),
        s(&t.key.schema),
        s(&t.key.table),
        names(&t.hidden),
        if t.invisible { "invisible = true\n" } else { "" },
        t.used,
    )
}

/// Read the file: nothing hidden when there is none. Only a plain file is read: a symbolic
/// link at the path (one to nothing too) is never followed.
pub fn load(path: &Path) -> Result<TableView, Unreadable> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(TableView::default()),
        Err(e) => return Err(Unreadable::Io(e.kind())),
        Ok(m) if !is_plain_file(&m) => return Err(Unreadable::NotAFile),
        Ok(_) => {}
    }
    let not_a_file = |e: io::Error| match std::fs::symlink_metadata(path) {
        Ok(m) if !is_plain_file(&m) => Unreadable::NotAFile,
        _ => Unreadable::Io(e.kind()),
    };
    let file = crate::fsutil::open_no_follow(path).map_err(not_a_file)?;
    if !is_plain_file(&file.metadata().map_err(|e| Unreadable::Io(e.kind()))?) {
        return Err(Unreadable::NotAFile);
    }
    let mut bytes = Vec::new();
    file.take(READ_MAX + 1).read_to_end(&mut bytes).map_err(|e| Unreadable::Io(e.kind()))?;
    if bytes.len() as u64 > READ_MAX {
        return Err(Unreadable::TooLarge);
    }
    let text = String::from_utf8(bytes).map_err(|_| Unreadable::Malformed { line: None })?;
    parse(&text)
}

/// The view in `text`, read strictly (see the module's doc).
pub fn parse(text: &str) -> Result<TableView, Unreadable> {
    let malformed = Unreadable::Malformed { line: None };
    let doc: toml::Table = text.parse().map_err(|e: toml::de::Error| Unreadable::Malformed {
        line: e.span().map(|s| text[..s.start.min(text.len())].matches('\n').count() + 1),
    })?;
    match doc.get("version") {
        Some(toml::Value::Integer(v)) if *v > VERSION => return Err(Unreadable::Newer(*v)),
        Some(toml::Value::Integer(v)) if (1..=VERSION).contains(v) => {}
        _ => return Err(malformed),
    }
    if doc.keys().any(|k| k != "version" && k != "tables") {
        return Err(malformed);
    }
    let tables = match doc.get("tables") {
        None => return Ok(TableView::default()),
        Some(toml::Value::Array(a)) => a,
        Some(_) => return Err(malformed),
    };
    let mut v = TableView::default();
    for t in tables {
        let t = t.as_table().ok_or(malformed)?;
        if !t.keys().all(|k| {
            ["profile", "database", "schema", "table", "hidden", "order", "invisible", "used"].contains(&k.as_str())
        }) {
            return Err(malformed);
        }
        let text = |k: &str| bounded(t.get(k)).ok_or(malformed);
        let profile = t.get("profile").and_then(toml::Value::as_str).and_then(ProfileId::parse).ok_or(malformed)?;
        let key = TableKey { profile, database: text("database")?, schema: text("schema")?, table: text("table")? };
        let used = t.get("used").and_then(toml::Value::as_integer).ok_or(malformed)?;
        let invisible = match t.get("invisible") {
            None => false,
            Some(v) => v.as_bool().ok_or(malformed)?,
        };
        let names = |of: &[toml::Value]| -> Result<Vec<String>, Unreadable> {
            let mut names = Vec::new();
            for n in of {
                let n = bounded(Some(n)).ok_or(malformed)?;
                if !names.contains(&n) && names.len() < NAMES {
                    names.push(n);
                }
            }
            Ok(names)
        };
        let hidden = names(t.get("hidden").and_then(toml::Value::as_array).ok_or(malformed)?)?;
        let order = match t.get("order") {
            None => Vec::new(),
            Some(o) => names(o.as_array().ok_or(malformed)?)?,
        };
        let table = Table { key, hidden, order, invisible, used };
        // A table named twice (a hand edit): the first is the one kept.
        if table.kept() && v.tables.len() < TABLES && !v.tables.iter().any(|x| x.key == table.key) {
            v.tables.push(table);
        }
    }
    Ok(v)
}

/// `v` as a text no longer than [`NAME_MAX_BYTES`].
fn bounded(v: Option<&toml::Value>) -> Option<String> {
    v.and_then(toml::Value::as_str).filter(|t| t.len() <= NAME_MAX_BYTES).map(str::to_string)
}

/// Write `text` (a [`TableView::to_toml`]) as the file, atomically and with mode 0600 on Unix,
/// never through a link nor into a file already there ([`crate::fsutil::replace_private`]).
pub fn write(path: &Path, text: &str) -> io::Result<()> {
    crate::fsutil::replace_private(path, text.as_bytes())
}

#[cfg(test)]
mod tests;
