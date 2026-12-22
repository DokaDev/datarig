//! Statements to fill in for a table: `SELECT`, `INSERT`, `UPDATE` and `DELETE` ([`template`]),
//! its name with its schema ([`qualified_name`]) and its columns ([`column_list`]), written as
//! the table's engine reads them.
//!
//! A place to fill in is written `<type>`. No engine reads an expression that starts
//! with `<`, so **a server refuses a statement with a place left in it** while it parses it, before
//! anything of it runs. That is why the places are neither parameters (`?`: SQLite runs a statement with one that has
//! no value, and takes it for NULL) nor values such as `''`, `0`, `NULL` or `DEFAULT` (the
//! columns not filled in would be written with them). A value written beside a place that stays
//! (`= 5 <integer>`) is refused too: what follows a place in a template is never an operand of its
//! `>`. With a value on both sides (`5 <date> 3`) it is a comparison, which MySQL, MariaDB and
//! SQLite read when the table has a column of that name.
//!
//! * `SELECT` lists every column and has nothing to fill in: it reads.
//! * `INSERT` leaves out what the server fills in itself: computed columns, numbered ones
//!   (identity, `AUTO_INCREMENT`, a default of `nextval(…)`), SQL Server's `rowversion`, a
//!   temporal table's period. With no column left there is no template ([`NoTemplate`]): an
//!   `INSERT … DEFAULT VALUES` would run as it is.
//! * `UPDATE` sets every other column than the primary key's and those that cannot be set, and
//!   finds the row by the primary key; a table of its key's columns only sets those.
//! * `UPDATE` and `DELETE` always have a `WHERE`: the primary key's columns, else one place for a
//!   condition. A `DELETE` has it on its first line, which alone would delete every row.
//!
//! A view gets a `SELECT` only: whether it can be written to is not known.

use crate::driver::structure::{ColumnFill, StructureColumn, TableStructure};
use crate::sql::dialect::Dialect;

/// The statement a template is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Statement {
    Select,
    Insert,
    Update,
    Delete,
}

impl Statement {
    pub const ALL: [Statement; 4] = [Statement::Select, Statement::Insert, Statement::Update, Statement::Delete];
}

/// Why a table has no template of a statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoTemplate {
    /// A view, or a materialised one: only a `SELECT` is written for it.
    View,
    /// The server listed no column of it.
    NoColumns,
    /// The server fills in every column itself: there is nothing to give a value to.
    NothingToWrite,
}

/// The longest `DELETE` written on one line, in characters.
const LINE: usize = 100;

/// Table `name` of schema `schema` with its schema, as SQL.
pub fn qualified_name(d: Dialect, schema: &str, name: &str) -> String {
    format!("{}.{}", d.quote_ident(schema), d.quote_ident(name))
}

/// The columns of `t` as a list in SQL, in the table's order: `id, name, "Order Date"`.
pub fn column_list(d: Dialect, t: &TableStructure) -> Result<String, NoTemplate> {
    match t.columns.is_empty() {
        true => Err(NoTemplate::NoColumns),
        false => Ok(t.columns.iter().map(|c| column(d, &c.name)).collect::<Vec<_>>().join(", ")),
    }
}

/// The template of statement `s` for table `schema.name`, whose structure is `t`.
pub fn template(d: Dialect, s: Statement, schema: &str, name: &str, t: &TableStructure) -> Result<String, NoTemplate> {
    if s != Statement::Select && !t.kind.takes_rows() {
        return Err(NoTemplate::View);
    }
    if t.columns.is_empty() {
        return Err(NoTemplate::NoColumns);
    }
    let table = qualified_name(d, schema, name);
    let names =
        |cs: &[&StructureColumn], sep: &str| cs.iter().map(|c| column(d, &c.name)).collect::<Vec<_>>().join(sep);
    let given = |cs: &[&StructureColumn], sep: &str| {
        cs.iter().map(|c| format!("{} = {}", column(d, &c.name), place(&c.type_name))).collect::<Vec<_>>().join(sep)
    };
    let all: Vec<&StructureColumn> = t.columns.iter().collect();
    // The primary key's columns, in its order; none when one of them is not listed.
    let key: Vec<&StructureColumn> = t
        .primary_key
        .iter()
        .flat_map(|k| &k.columns)
        .map(|n| t.columns.iter().find(|c| c.name == *n))
        .collect::<Option<_>>()
        .unwrap_or_default();
    let row = |and: &str| match key.is_empty() {
        true => "<condition>".to_string(),
        false => given(&key, and),
    };
    Ok(match s {
        Statement::Select => format!("SELECT {}\nFROM {table};\n", names(&all, ",\n       ")),
        Statement::Insert => {
            let cs: Vec<_> = all.into_iter().filter(|c| inserted(c)).collect();
            if cs.is_empty() {
                return Err(NoTemplate::NothingToWrite);
            }
            let places = cs.iter().map(|c| place(&c.type_name)).collect::<Vec<_>>().join(",\n        ");
            format!("INSERT INTO {table}\n       ({})\nVALUES ({places});\n", names(&cs, ",\n        "))
        }
        Statement::Update => {
            let settable: Vec<_> = all.into_iter().filter(|c| set(c)).collect();
            let (keys, others): (Vec<_>, Vec<_>) =
                settable.into_iter().partition(|c| key.iter().any(|k| k.name == c.name));
            let cs = if others.is_empty() { keys } else { others };
            if cs.is_empty() {
                return Err(NoTemplate::NothingToWrite);
            }
            format!("UPDATE {table}\nSET {}\nWHERE {};\n", given(&cs, ",\n    "), row("\n  AND "))
        }
        Statement::Delete => {
            let line = format!("DELETE FROM {table} WHERE {};\n", row(" AND "));
            match line.chars().count() > LINE {
                true => format!("DELETE FROM {table} WHERE {};\n", row("\n  AND ")),
                false => line,
            }
        }
    })
}

/// A column's name as SQL that the server reads as that column, never as a call.
fn column(d: Dialect, name: &str) -> String {
    d.engine().spec().sort.name(d, name)
}

/// The place for a value of type `type_name`: `<integer>`, `<numeric(10,2)>`. A type whose name
/// holds anything but letters, digits, `_`, spaces, parentheses, commas and dots (a name of the
/// user's in quotes, an `enum('a','b')`) is `<value>`: nothing in a place may end the statement,
/// a string or a comment.
fn place(type_name: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_ (),.".contains(c);
    let starts = type_name.starts_with(|c: char| c.is_ascii_alphabetic());
    match starts && type_name.chars().all(plain) {
        true => format!("<{type_name}>"),
        false => "<value>".to_string(),
    }
}

/// Column `c` is given a value in an `INSERT`: the server does not fill it in itself.
fn inserted(c: &StructureColumn) -> bool {
    match &c.fill {
        ColumnFill::Default => !c.default.as_deref().is_some_and(|d| d.starts_with("nextval(")),
        ColumnFill::Stored(_)
        | ColumnFill::Virtual(_)
        | ColumnFill::IdentityAlways
        | ColumnFill::IdentityByDefault
        | ColumnFill::AutoIncrement
        | ColumnFill::ServerSet => false,
    }
}

/// Column `c` may be set by an `UPDATE`.
fn set(c: &StructureColumn) -> bool {
    match &c.fill {
        ColumnFill::Default | ColumnFill::IdentityByDefault | ColumnFill::AutoIncrement => true,
        ColumnFill::Stored(_) | ColumnFill::Virtual(_) | ColumnFill::IdentityAlways | ColumnFill::ServerSet => false,
    }
}

#[cfg(test)]
mod tests;
