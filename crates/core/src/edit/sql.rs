//! An edit format: the ways it finds a row again, which values it compares exactly, and the text
//! of its statements. The planner (`plan`) is the only caller of the statement builders, and it
//! checks every statement they write before it keeps it.

mod mariadb;
mod mssql;
mod mysql;
mod pg;
mod sqlite;

pub use mariadb::MariaDb;
pub use mssql::Mssql;
pub use mysql::MySql;
pub use pg::Postgres;
pub use sqlite::Sqlite;

use super::plan::{Deletes, Where};
use super::target::{TableColumn, TableRef};
use crate::driver::structure::{Reads, RelationKind, StructureColumn};
use crate::driver::{StorageClass, ValueKind};
use crate::sql::dialect::Language;

/// A way of finding a row of a table again ([`EditSql::offers`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// By its primary key, when the result holds every column of it.
    Primary,
    /// By a unique key whose columns are all `NOT NULL`, when the result holds every column of
    /// it.
    Unique,
    /// By every value of it the result shows that compares exactly.
    Values,
}

/// Whether a value read from a result finds its row again when compared with the column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exactness {
    /// The value as read compares equal to the stored one, and only to it.
    Exact,
    /// It may not: the column is left out when a row is found by its values.
    Inexact(Inexact),
}

/// Why a column's values do not compare exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inexact {
    /// A floating-point number: its text may round.
    Approximate,
    /// A document (JSON, XML): its text may be another spelling of the stored value.
    Document,
    /// A geometric or spatial value.
    Geometry,
    /// The server shows less of it than it holds, whatever its value (SQL Server's `vector`: eight digits of each
    /// number, where telling two apart takes nine): what is shown is compared, and that is said.
    InPart,
    /// A type the format does not know compares exactly.
    Unknown,
    /// A value the result shows in a form of its own, not one the format writes back as the
    /// value (SQL Server's CLR types, shown as their bytes; a `sql_variant`, whose value would
    /// be written as text): it is neither compared nor set ([`super::ColumnReason::Opaque`]).
    Opaque,
    /// Another value at each read ([`Reads::Anew`]).
    Anew,
    /// A mask in place of the value ([`Reads::Masked`]).
    Masked,
}

/// A table column a result column comes from, as a format judges it.
#[derive(Clone, Copy, Debug)]
pub struct ColumnInfo<'a> {
    /// What the result read its values as.
    pub kind: ValueKind,
    /// The result's type name for it, as the server named it.
    pub result_type: &'a str,
    /// The table's column.
    pub column: &'a StructureColumn,
}

impl ColumnInfo<'_> {
    /// Whether its values compare exactly for `f` ([`EditSql::exactness`]). Never one whose read gives something
    /// else than what is stored, whatever its type.
    pub fn exactness(&self, f: &dyn EditSql) -> Exactness {
        match self.column.reads {
            Reads::Stored => f.exactness(self),
            Reads::Anew => Exactness::Inexact(Inexact::Anew),
            Reads::Masked => Exactness::Inexact(Inexact::Masked),
        }
    }
}

/// What a cell of a change is set to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// This value, as text in the form the result shows the column's values.
    Text(String),
    Null,
    /// The column's default (its identity, auto-increment or default expression).
    Default,
}

/// Which of the rows a statement's condition matches it changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every one.
    All,
    /// One of them (they are the same in every column).
    One,
}

/// The SQL of one edit format. Its answers depend on the format alone (and the column asked
/// about), never on the session. The statement builders write one statement each, start it as
/// `UPDATE <table> SET `, `DELETE FROM <table> WHERE ` or `INSERT INTO <table> ` (one space
/// each, the table as [`EditSql::table`] writes it), and end a write with `WHERE <condition>`
/// as it was given and one of its [`EditSql::tails`]: the planner checks all of it. Identifiers
/// are best always quoted: a bare one that is a key word (`update`, `from`) makes the planner
/// refuse the statement.
pub trait EditSql {
    /// The ways it finds a row again, in the order it prefers them.
    fn offers(&self) -> &'static [Offer];

    /// Whether values of column `c` compare exactly: the format's statements find a row by
    /// comparing such a value byte for byte (as stored), never by the column's collation, so a
    /// value matches only the rows that hold that very value, at least as finely as any unique
    /// index compares. A type it does not know is [`Inexact::Unknown`]: an allowlist.
    fn exactness(&self, c: &ColumnInfo) -> Exactness;

    /// The language its statements are written in (the planner reads them back in it).
    fn language(&self) -> Language;

    /// Whether a table with a trigger is refused ([`super::ReadOnly::Triggers`]): the count the
    /// server gives for a write may then hold the trigger's own.
    fn refuses_triggers(&self) -> bool;

    /// For a format that refuses a table with a trigger, a read of table `t`'s triggers as the
    /// session that applies a change finds them, one row each, and a row when the name reaches
    /// no table it may see ([`Expect::Triggers`](super::Expect::Triggers)): the Apply runs it in
    /// its transaction and stands only when it returns none. `None` for a format that does not
    /// refuse them.
    fn triggers(&self, t: &TableRef) -> Option<String>;

    /// A read of the time zone of the session that runs it, one row of one text, for a server that shows and reads a
    /// value that is a moment in it without saying so ([`Expect::Zone`](super::Expect::Zone)). `None`: none is, or
    /// the text has its offset.
    fn zone(&self) -> Option<&'static str> {
        None
    }

    /// Statements that ask the session for its place ([`super::Place`]) for changes to `t`, each alone, the one that
    /// says most first: rows of a name and a text. `alone`: as [`super::EditTarget::alone`]. Among the facts is the
    /// table, without a value where its name reaches none; each that may use something of the session that is not
    /// among them is there as well ([`super::Hidden`]). None for a format that can't ask.
    fn place(&self, _t: &TableRef, _alone: bool) -> Vec<String> {
        Vec::new()
    }

    /// The format it writes ([`format`] gives it back for it).
    fn edit_format(&self) -> crate::driver::EditFormat;

    /// Table `t` as its statements name it, exactly (the planner finds it there).
    fn table(&self, t: &TableRef) -> String;

    /// Table column `name` as an identifier.
    fn column(&self, name: &str) -> String;

    /// Value `v` of column `c` as SQL: a literal of the column's type, `NULL` or `DEFAULT`.
    fn value(&self, c: &TableColumn, v: &Value) -> String;

    /// A condition true exactly for the rows whose column `c` holds `v` (`None`: NULL), the
    /// value as the result read it: NULL-safe, and byte for byte for an exact column.
    fn eq_exact(&self, c: &TableColumn, v: Option<&str>) -> String;

    /// A condition true exactly for the rows whose column `c`, of any type, holds NULL.
    fn is_null(&self, c: &TableColumn) -> String {
        self.eq_exact(c, None)
    }

    /// Conditions that are all true for the rows whose column `c` holds `v` (`None`: NULL) of storage class
    /// `class`, for a value [`EditSql::eq_exact`] does not compare: the column's type or the shown text
    /// does not tell which value it is, or it is long, and each condition has a piece of it. None where the
    /// format cannot say: the value is not compared.
    fn eq_class(&self, _c: &TableColumn, _v: Option<&str>, _class: Option<StorageClass>) -> Vec<String> {
        Vec::new()
    }

    /// Whether the conditions of [`EditSql::eq_class`] for value `v` of storage class `class` leave a part of it
    /// out: it is that long. A change of that part is not seen.
    fn in_part(&self, _v: &str, _class: StorageClass) -> bool {
        false
    }

    /// How many rows of `t` match `w`: a plain read, which locks no row.
    fn count(&self, t: &TableRef, w: &Where) -> String;

    /// A read of the rows of `t` that match `w`, one row each, that locks them, failing at once
    /// when another session holds one.
    fn check(&self, t: &TableRef, w: &Where) -> String;

    /// Whether its driver reads values again in a check ([`EditSql::check_reading`]) and compares them with the
    /// ones that were read ([`super::Expect::Same`]): how a value is compared that no condition does.
    fn reads_again(&self) -> bool {
        false
    }

    /// [`EditSql::check`], returning `columns` of each row (one at least).
    fn check_reading(&self, t: &TableRef, w: &Where, columns: &[&TableColumn]) -> String {
        let one = self.check(t, w);
        let names: Vec<String> = columns.iter().map(|c| self.column(&c.column.name)).collect();
        match one.strip_prefix("SELECT 1 ") {
            Some(rest) => format!("SELECT {} {rest}", names.join(", ")),
            None => one,
        }
    }

    /// For a format whose server takes one statement at a time, the one that deletes several rows of `t`, each found by
    /// the condition that it has alone and its primary key, `key` ([`super::as_one`]). It locks no other row.
    fn deletes(&self, _t: &TableRef, _key: &[&TableColumn]) -> Option<Deletes> {
        None
    }

    /// What a check names right after the table, exactly: a table hint that locks the rows it
    /// reads (SQL Server's `WITH (UPDLOCK, ROWLOCK)`), or nothing.
    fn check_hint(&self) -> &'static str;

    /// A read of every column of `t` that lists the columns of the table the name reaches on the
    /// session that runs it ([`Expect::Columns`](super::Expect::Columns)): `SELECT * FROM <table>
    /// WHERE <false>`, whose answer names them and returns no row, or (MySQL and MariaDB, where
    /// `SELECT *` leaves `INVISIBLE` columns out) `SHOW COLUMNS FROM <table>`, whose rows do.
    fn columns(&self, t: &TableRef) -> String;

    /// Set `set` (column, SQL value) in the rows of `t` that match `w`, or in one of them; `None`
    /// when the format cannot change just one.
    fn update(&self, t: &TableRef, set: &[(&TableColumn, String)], w: &Where, scope: Scope) -> Option<String>;

    /// Delete the rows of `t` that match `w`, or one of them; `None` when the format cannot
    /// delete just one.
    fn delete(&self, t: &TableRef, w: &Where, scope: Scope) -> Option<String>;

    /// What an `UPDATE` or a `DELETE` of its may hold after the condition it was given:
    /// nothing, or its own end (`LIMIT 1`, the close of the subquery that picks one row,
    /// `RETURNING *`), each exactly as it writes it.
    fn tails(&self) -> &'static [&'static str];

    /// Insert one row into `t` with `cells` (column, SQL value); the other columns take their
    /// defaults (none given: every column does).
    fn insert(&self, t: &TableRef, cells: &[(&TableColumn, String)]) -> String;

    /// An `INSERT` of several rows into `t` that gives each of `columns` (one at least) a value: the
    /// text before the rows and after them. A row is its SQL values in parentheses, with a comma
    /// between two rows. The statement answers the columns `back` of each row as stored, in the
    /// rows' order; `None` when there are some and the format has no such answer.
    fn insert_rows(&self, t: &TableRef, columns: &[&TableColumn], back: &[&TableColumn]) -> Option<(String, String)>;

    /// `value` of column `c`, as [`EditSql::value`] writes it, for one of several rows ([`EditSql::insert_rows`]), where
    /// a server may read it otherwise beside the values of the other rows.
    fn among_rows(&self, _: &TableColumn, value: String) -> String {
        value
    }

    /// The most rows such a statement has: the server takes no more, or takes them slower.
    fn most_rows(&self) -> usize;

    /// What many rows put into a table in one transaction do to other sessions until it ends.
    fn while_open(&self) -> WhileOpen;

    /// After rows came with values of their own for column `c` of `t`, the statement that makes
    /// the server number the next row after them; `None` where the server does so by itself, or
    /// does not number `c`.
    fn number_after(&self, t: &TableRef, c: &StructureColumn) -> Option<String>;

    /// The condition that finds the row whose column `c` was set to `value` (as [`EditSql::value`] writes it), in every
    /// session, and no row whose value a unique index takes for another one. `None` where a comparison may
    /// miss that row: the server keeps a number the literal is not, or reads the literal by a setting of the
    /// session. Measured for the values an import takes.
    fn found_by(&self, c: &TableColumn, value: &str) -> Option<String>;

    /// Whether [`EditSql::ask`] says of column `c` just what a unique index of it does: an allowlist of the types that
    /// were compared with the index, value by value, on the engine's servers. What it does not know is not asked for.
    fn asks_for(&self, c: &TableColumn) -> bool;

    /// The reads that say which of `rows` have their key in `t` already: `columns` are the key's, and a row is a value
    /// for each, as [`EditSql::value`] writes it. Every row is answered, those without the key too: an answer is the
    /// place of its first row, from 0, and a `1` or `t` for a row that is there, a `0` or `f` for one that is not, for
    /// that row and those after it ([`crate::import::answered`]). `None`: a column is not one it asks for, or a row has no value
    /// for it.
    fn ask(
        &self,
        t: &TableRef,
        kind: RelationKind,
        columns: &[&TableColumn],
        rows: &[Vec<String>],
    ) -> Option<Vec<String>>;

    /// The query that says what became of an import into `t` whose commit had no answer, and how its answer is
    /// read. `key`: the condition that finds the file's first row by a unique key, when it fills one; `mark`:
    /// what the driver said of the transaction, and who the import's user was. The server may still hold it open and commit it later, so a row
    /// that is not there says nothing by itself.
    fn decided(&self, t: &TableRef, key: Option<&str>, mark: Option<&Mark>) -> (Option<String>, Decided);
}

/// What names an import's transaction to the server afterwards.
#[derive(Clone, Copy, Debug)]
pub struct Mark<'a> {
    /// Its number, or its session's.
    pub id: &'a str,
    /// Its session's user, as the server names it.
    pub user: Option<&'a str>,
}

/// How the answer to [`EditSql::decided`]'s query is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decided {
    /// The state of the transaction: `committed`, `aborted` or `in progress`.
    Status,
    /// The rows with the key, 1 or 0. It waits while the transaction is open.
    Waits,
    /// The rows with the key as they are now: 0 may still become 1.
    Now,
    /// Whether the session is still there, 1 or 0; not what became of its rows. NULL for another user, who
    /// may not see it.
    Session,
    /// All rows of the table. It waits while the transaction is open; the number says nothing.
    WaitsOnly,
    /// No query says anything.
    Nothing,
}

/// [`EditSql::decided`] by the rows with the key as they are now.
fn key_now(table: &str, key: Option<&str>) -> (Option<String>, Decided) {
    match key {
        Some(key) => (Some(format!("SELECT COUNT(*) FROM {table} WHERE {key}")), Decided::Now),
        None => (None, Decided::Nothing),
    }
}

/// What a transaction that puts rows into a table keeps other sessions from ([`EditSql::while_open`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhileOpen {
    /// From giving a row a key it has given. `cleanup`: the server cannot remove the dead rows of
    /// any table meanwhile (PostgreSQL's vacuum).
    SameKeys { cleanup: bool },
    /// From reading the whole table too, unless the database reads row versions. The server keeps a
    /// lock for each row, in its memory.
    TableReads,
    /// From writing anything in the database.
    EveryWrite,
}

/// Whether `row` can be asked for by the key of `columns`: a value for each, none of them NULL. No NULL equals another,
/// but a unique index may hold that it does (SQL Server's, PostgreSQL's `NULLS NOT DISTINCT`).
fn askable(f: &dyn EditSql, columns: &[&TableColumn], row: &[String]) -> bool {
    let value = |v: &String| !["NULL", "DEFAULT"].contains(&v.as_str());
    !columns.is_empty() && columns.len() == row.len() && columns.iter().all(|c| f.asks_for(c)) && row.iter().all(value)
}

/// `EXISTS` for the rows of `from` with the key `row` ([`EditSql::found_by`] for each of `columns`).
fn there(f: &dyn EditSql, from: &str, columns: &[&TableColumn], row: &[String]) -> Option<String> {
    if !askable(f, columns, row) {
        return None;
    }
    let key: Option<Vec<String>> = columns.iter().zip(row).map(|(c, v)| f.found_by(c, v)).collect();
    Some(format!("EXISTS (SELECT 1 FROM {from} WHERE {})", key?.join(" AND ")))
}

/// [`EditSql::insert_rows`] for a format that answers no column of the rows.
fn plain_rows(
    f: &dyn EditSql,
    t: &TableRef,
    columns: &[&TableColumn],
    back: &[&TableColumn],
) -> Option<(String, String)> {
    let names: Vec<String> = columns.iter().map(|c| f.column(&c.column.name)).collect();
    back.is_empty().then(|| (format!("INSERT INTO {} ({}) VALUES ", f.table(t), names.join(", ")), String::new()))
}

/// The SQL of format `f`: one writer per format, chosen here and nowhere else.
pub fn format(f: crate::driver::EditFormat) -> Box<dyn EditSql> {
    match f {
        crate::driver::EditFormat::Postgres => Box::new(Postgres),
        crate::driver::EditFormat::MySql(m) => Box::new(MySql(m)),
        crate::driver::EditFormat::MariaDb => Box::new(MariaDb),
        crate::driver::EditFormat::Sqlite => Box::new(Sqlite),
        crate::driver::EditFormat::Mssql => Box::new(Mssql),
    }
}
