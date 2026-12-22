//! Edits of a result's rows on a SQLite file, as the app makes them: the table and its key
//! read on the metadata session, the rows read on the query session (each column with the table
//! column it comes from), the statements written by `edit`, and the Apply in one transaction.

mod common;
#[path = "../../../core/tests/template_live/mod.rs"]
mod template_live;

use common::*;
use datarig_core::driver::keys::KeyCatalog;
use datarig_core::driver::structure::TableStructure;
use datarig_core::driver::{
    AppliedStep, ApplyError, ApplyFailure, ApplyTx, Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent,
    EditFormat, PagingMode, ReadIn, Session, SessionRole,
};
use datarig_core::edit::{
    self, Choice, EditBatch, EditTarget, Expect, Facts, Identity, Origin, ReadOnly, Step, Value, count_statements,
};
use datarig_core::engine::{EngineId, Fact};
use datarig_core::export::{Column, Kind, SqlColumn, Target, sql_cells, sql_insert};
use datarig_core::sql::dialect::Dialect;
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::mpsc::UnboundedReceiver;

const D: Dialect = Dialect::Sqlite;

const SHOP: &str = "CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT NOT NULL, price NUMERIC);
    CREATE TABLE codes(code TEXT PRIMARY KEY, n INTEGER) WITHOUT ROWID;
    CREATE TABLE notes(body TEXT, n INTEGER);
    CREATE VIEW cheap AS SELECT * FROM items WHERE price < 10;
    INSERT INTO items(name, price) VALUES ('a', 1.5), ('b', 20), ('c', 3);
    INSERT INTO codes VALUES ('x', 1), ('y', 2);
    INSERT INTO notes VALUES ('one', 1), ('two', 2), ('two', 2), ('0x0A', 3);";

/// What the app reads before an edit: the key catalogue and a table's structure (metadata
/// session), and a result's columns and rows (query session).
struct Read {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    catalog: KeyCatalog,
    meta: Session,
    meta_rx: UnboundedReceiver<DbEvent>,
    next: u64,
}

impl Read {
    async fn open(cfg: &datarig_core::profile::ConnectionConfig, read_only: bool) -> Self {
        let mut opts = ConnectOptions::new(100, SessionRole::Meta, "it");
        opts.read_only = true;
        let (meta, mut meta_rx) = connect(cfg, SessionRole::Meta, opts);
        connected(&mut meta_rx).await;
        let catalog = loop {
            if let DbEvent::Keys(keys) = next(&mut meta_rx).await {
                break keys.unwrap();
            }
        };
        let mut opts = options(100);
        opts.read_only = read_only;
        let (session, rx) = query(cfg, opts).await;
        Self { session, rx, catalog, meta, meta_rx, next: 1 }
    }

    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    async fn structure(&mut self, table: &str) -> TableStructure {
        self.meta.send(DbCommand::LoadStructure { schema: "main".into(), table: table.into() });
        loop {
            if let DbEvent::Structure { result, .. } = next(&mut self.meta_rx).await {
                return *result.unwrap();
            }
        }
    }

    async fn rows(&mut self, sql: &str) -> (Vec<ColumnMeta>, Vec<Vec<Cell>>) {
        let id = self.id();
        execute_in(&self.session, id, &[sql], None, PagingMode::Hold);
        let DbEvent::Page { columns: Some(columns), rows, more: false, .. } = next(&mut self.rx).await else {
            panic!("one page of {sql}")
        };
        (columns, rows)
    }

    /// The edit target of the rows `sql` reads of `table`, or why it has none.
    async fn target(&mut self, table: &str, sql: &str) -> Result<(EditTarget, Vec<Vec<Cell>>), ReadOnly> {
        let (columns, rows) = self.rows(sql).await;
        let source = edit::source(D, Some(&self.catalog), &columns, sql)?;
        let s = self.structure(table).await;
        let mut t = source.target(&s, &edit::Sqlite)?;
        // Whether one or all of identical rows may be chosen: the engine's rules.
        let Fact::Known(rules) = EngineId::Sqlite.spec().edit else { panic!("SQLite takes edits") };
        t.choice_on(rules.duplicates_choice(None, None, EditFormat::Sqlite), EditFormat::Sqlite);
        Ok((t, rows))
    }

    async fn apply(&mut self, steps: Vec<Step>) -> Result<Vec<AppliedStep>, ApplyFailure> {
        let id = self.id();
        self.session.send(DbCommand::ApplyEdits { id, steps, tx: ApplyTx::Commit });
        loop {
            if let DbEvent::Applied { id: got, result } = next(&mut self.rx).await {
                assert_eq!(got, id);
                return result;
            }
        }
    }

    async fn run(&mut self, sql: &str) {
        let id = self.id();
        execute_in(&self.session, id, &[sql], None, PagingMode::Hold);
        let events = answer(&mut self.rx, id).await;
        assert!(!matches!(events.last(), Some(DbEvent::Failed { .. })), "{sql}: {events:?}");
    }
}

/// The steps of batch `b` on target `t`, each cell whole as the copy rules of the session's
/// values say (`export::sql_cells`), `matches` counted for rows found by their values.
fn steps(t: &EditTarget, b: &EditBatch, columns: &[ColumnMeta], matches: &[(usize, u64)]) -> Vec<Step> {
    let whole = |r: usize, c: usize| {
        let m = &columns[c];
        let col = [SqlColumn {
            name: &m.name,
            type_name: &m.type_name,
            kind: m.kind,
            auto_increment: false,
            ascii_whole_only: m.ascii_whole_only,
            undecodable: m.undecodable,
            may_be_cut: m.may_be_cut,
        }];
        let orig = b.rows().find(|(row, _)| *row == r).and_then(|(_, e)| e.orig.get(c).cloned().flatten());
        orig.is_none_or(|v| sql_cells(D, &col, &ReadIn::Unknown, None).is_ok_and(|cells| cells.cell(0, &v).is_ok()))
    };
    let matches: BTreeMap<usize, u64> = matches.iter().copied().collect();
    let choices: BTreeMap<usize, Choice> = matches.keys().map(|r| (*r, Choice::All)).collect();
    let invalid: BTreeSet<(Origin, usize)> = BTreeSet::new();
    let facts =
        Facts { whole: &whole, matches: &matches, choices: &choices, invalid: &invalid, invalid_for: b.revision() };
    edit::plan(t, b, &edit::Sqlite, &facts).unwrap_or_else(|e| panic!("{e:?}")).steps
}

fn one(path: &std::path::Path, sql: &str) -> String {
    rusqlite::Connection::open(path).unwrap().query_row(sql, [], |r| r.get::<_, String>(0)).unwrap()
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

/// Which key finds a row: a rowid table's `INTEGER PRIMARY KEY` and a `WITHOUT ROWID` table's
/// primary key; a table without one by its values (never by the rowid, which a result that
/// shows it cannot edit); a view not at all.
#[tokio::test]
async fn a_row_is_found_by_the_tables_own_key_or_its_values_never_by_the_rowid() {
    let dir = Scratch::new("edit-keys");
    let path = dir.db("f.db", SHOP);
    let mut r = Read::open(&profile(&path), false).await;
    let (t, _) = r.target("items", "SELECT * FROM items").await.unwrap();
    assert_eq!(t.identity, Identity::Key { primary: true, columns: vec![0] });
    let (t, _) = r.target("codes", "SELECT * FROM codes").await.unwrap();
    assert_eq!(t.identity, Identity::Key { primary: true, columns: vec![0] });
    let (t, _) = r.target("notes", "SELECT * FROM notes").await.unwrap();
    assert!(matches!(t.identity, Identity::Values { ref columns, .. } if columns == &[0, 1]), "{:?}", t.identity);
    assert!(r.target("notes", "SELECT rowid, * FROM notes").await.is_err(), "the rowid is no column of the table");
    let view = r.target("cheap", "SELECT * FROM cheap").await;
    assert!(matches!(view, Err(ReadOnly::Source(_))), "{view:?}");
}

/// A column whose values are stored as they come may hold values of different kinds shown alike
/// (a `STRICT` table's `ANY` column: the integer `1` and the text `'1'`; a `BLOB` one: a blob and
/// text spelling it): such a key finds no row, and rows found by their other values that match
/// several are refused, never one changed in place of another.
#[tokio::test]
async fn a_key_whose_kinds_are_shown_alike_finds_no_row() {
    let dir = Scratch::new("edit-any");
    let path = dir.db(
        "f.db",
        "CREATE TABLE a(k ANY PRIMARY KEY, v TEXT) STRICT; INSERT INTO a VALUES (1, 'old'), ('1', 'old');
         CREATE TABLE b(k BLOB PRIMARY KEY, v TEXT) WITHOUT ROWID; INSERT INTO b VALUES ('0xFF', 'x'), (X'FF', 'x');",
    );
    let before = bytes(&path);
    let mut r = Read::open(&profile(&path), false).await;
    for table in ["a", "b"] {
        let sql = format!("SELECT * FROM {table}");
        let (t, rows) = r.target(table, &sql).await.unwrap();
        assert!(
            matches!(t.identity, Identity::Values { ref columns, .. } if columns == &[1]),
            "{table}: {:?}",
            t.identity
        );
        let (columns, _) = r.rows(&sql).await;
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("new"), |i| rows[i].clone());
        let whole = |_: usize, _: usize| true;
        let matches = BTreeMap::from([(0, 2)]);
        let facts = Facts {
            whole: &whole,
            matches: &matches,
            choices: &BTreeMap::new(),
            invalid: &BTreeSet::new(),
            invalid_for: b.revision(),
        };
        let planned = edit::plan(&t, &b, &edit::Sqlite, &facts);
        assert!(matches!(planned, Err(edit::PlanError::Ambiguous { row: 0, matches: 2 })), "{table}: {planned:?}");
        let _ = columns;
    }
    drop(r);
    assert_eq!(bytes(&path), before);
}

/// An update, a delete and an insert by the key, and an update of rows found by their values,
/// each written to the file; a new row without its `INTEGER PRIMARY KEY` takes the next number.
#[tokio::test]
async fn changes_by_key_and_by_values_are_written() {
    let dir = Scratch::new("edit-write");
    let path = dir.db("f.db", SHOP);
    let mut r = Read::open(&profile(&path), false).await;
    let (t, rows) = r.target("items", "SELECT * FROM items ORDER BY id").await.unwrap();
    let (columns, _) = r.rows("SELECT * FROM items ORDER BY id").await;
    let orig = |i: usize| rows[i].clone();
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("it's new"), orig);
    b.set(&[(0, 2)], &text("2.50"), orig);
    b.delete(&[1], orig);
    b.add(2, None, vec![Value::Default, text("d"), Value::Null]);
    let applied = r.apply(steps(&t, &b, &columns, &[])).await.unwrap();
    assert_eq!(applied.iter().map(|a| a.count).collect::<Vec<_>>(), [1, 1, 1, 1, 1]);
    assert_eq!(one(&path, "SELECT name || '|' || price FROM items WHERE id = 1"), "it's new|2.5");
    assert_eq!(one(&path, "SELECT group_concat(id || name, ',') FROM items"), "1it's new,3c,4d");

    let (t, rows) = r.target("notes", "SELECT * FROM notes").await.unwrap();
    let (columns, _) = r.rows("SELECT * FROM notes").await;
    let mut b = EditBatch::new();
    b.set(&[(1, 0)], &text("deux"), |i| rows[i].clone());
    let counts = count_statements(&t, &b, &edit::Sqlite, &|_, _| true).unwrap();
    assert_eq!(counts.len(), 1);
    let applied = r.apply(steps(&t, &b, &columns, &[(1, 2)])).await.unwrap();
    // The check, the read of the table's columns, the write.
    assert_eq!(applied.iter().map(|a| a.count).collect::<Vec<_>>(), [2, 0, 2], "both rows the same in every column");
    assert_eq!(one(&path, "SELECT group_concat(body, ',') FROM notes WHERE n = 2"), "deux,deux");
}

/// All of several rows the same in every column reads the table's columns after the check and
/// before the write, written with its schema (`"main"`: a temporary table of the same name does
/// not take it). Where that read lists other columns than those the rows were found the same in,
/// nothing is applied.
#[tokio::test]
async fn all_of_identical_rows_is_applied_only_where_the_table_has_the_columns_read() {
    let dir = Scratch::new("edit-columns");
    let path = dir.db("f.db", SHOP);
    let mut r = Read::open(&profile(&path), false).await;
    let (t, rows) = r.target("notes", "SELECT * FROM notes").await.unwrap();
    let (columns, _) = r.rows("SELECT * FROM notes").await;
    let mut b = EditBatch::new();
    b.set(&[(1, 0)], &text("deux"), |i| rows[i].clone());
    let planned = steps(&t, &b, &columns, &[(1, 2)]);
    assert_eq!(planned[1].sql, r#"SELECT * FROM "main"."notes" WHERE 0"#);
    assert_eq!(planned[1].expect, Expect::Columns(vec!["body".into(), "n".into()]));
    let mut other = planned.clone();
    other[1].expect = Expect::Columns(vec!["body".into(), "n".into(), "extra".into()]);
    let got = r.apply(other).await;
    let listed = ApplyError::Columns { got: vec!["body".into(), "n".into()] };
    assert_eq!(got.map(|done| done.len()), Err(ApplyFailure { step: Some(1), why: listed }));
    assert_eq!(one(&path, "SELECT group_concat(body, ',') FROM notes WHERE n = 2"), "two,two");
    // A session that labels result columns with their table (`notes.body`): the read compares
    // the table's own names of its columns, not the labels.
    r.run("PRAGMA short_column_names = OFF").await;
    r.run("PRAGMA full_column_names = ON").await;
    let (labels, _) = r.rows("SELECT * FROM notes WHERE 0").await;
    let labels: Vec<&str> = labels.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(labels, ["notes.body", "notes.n"]);
    let applied = r.apply(planned).await.unwrap();
    assert_eq!(applied.iter().map(|a| a.count).collect::<Vec<_>>(), [2, 0, 2]);
    assert_eq!(one(&path, "SELECT group_concat(body, ',') FROM notes WHERE n = 2"), "deux,deux");
}

/// Text spelled as bytes are shown (`0x…`) could be a blob or the text: such a value never finds
/// its row.
#[tokio::test]
async fn a_value_shown_as_another_kinds_never_finds_a_row() {
    let dir = Scratch::new("edit-alike");
    let path = dir.db("f.db", SHOP);
    let mut r = Read::open(&profile(&path), false).await;
    let (t, rows) = r.target("notes", "SELECT * FROM notes WHERE n = 3").await.unwrap();
    let (columns, _) = r.rows("SELECT * FROM notes WHERE n = 3").await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("4"), |i| rows[i].clone());
    let whole = |_: usize, c: usize| c != 0;
    let none = BTreeMap::new();
    let facts = Facts {
        whole: &whole,
        matches: &none,
        choices: &BTreeMap::new(),
        invalid: &BTreeSet::new(),
        invalid_for: b.revision(),
    };
    assert!(matches!(edit::plan(&t, &b, &edit::Sqlite, &facts), Err(edit::PlanError::NotWhole { row: 0, column: 0 })));
    // As the copy rules judge the value.
    let m = &columns[0];
    let col = [SqlColumn {
        name: &m.name,
        type_name: &m.type_name,
        kind: m.kind,
        auto_increment: false,
        ascii_whole_only: m.ascii_whole_only,
        undecodable: m.undecodable,
        may_be_cut: m.may_be_cut,
    }];
    assert!(sql_cells(D, &col, &ReadIn::Unknown, None).unwrap().cell(0, "0x0A").is_err());
}

/// A row another connection changed since it was read is not overwritten: its check finds no
/// row, and nothing is written.
#[tokio::test]
async fn a_row_changed_since_it_was_read_is_not_overwritten() {
    let dir = Scratch::new("edit-lost");
    let path = dir.db("f.db", SHOP);
    let mut r = Read::open(&profile(&path), false).await;
    let (t, rows) = r.target("items", "SELECT * FROM items").await.unwrap();
    let (columns, _) = r.rows("SELECT * FROM items").await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("mine"), |i| rows[i].clone());
    let steps = steps(&t, &b, &columns, &[]);
    rusqlite::Connection::open(&path).unwrap().execute("UPDATE items SET name = 'theirs' WHERE id = 1", []).unwrap();
    let before = bytes(&path);
    let failed = r.apply(steps).await.unwrap_err();
    assert_eq!(failed, ApplyFailure { step: Some(0), why: ApplyError::Count { got: 0 } });
    assert_eq!(bytes(&path), before);
    assert_eq!(one(&path, "SELECT name FROM items WHERE id = 1"), "theirs");
}

/// A file another connection holds for writing: the Apply waits no longer than the session's
/// lock wait (none here) and writes nothing.
#[tokio::test]
async fn a_busy_file_writes_nothing() {
    let dir = Scratch::new("edit-busy");
    let path = dir.db("f.db", SHOP);
    let mut r = Read::open(&profile(&path), false).await;
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let before = bytes(&path);
    let step = Step {
        sql: r#"UPDATE "main"."items" SET "name" = 'x' WHERE "id" = 1"#.into(),
        expect: Expect::Affected(1),
        origin: Origin::Row(0),
        one: false,
    };
    let failed = r.apply(vec![step]).await.unwrap_err();
    assert!(matches!(failed, ApplyFailure { step: None, why: ApplyError::Db(DbError::LockTimeout(_)) }), "{failed:?}");
    other.execute_batch("ROLLBACK").unwrap();
    assert_eq!(bytes(&path), before);
}

fn write(sql: &str, n: u64) -> Step {
    Step { sql: sql.into(), expect: Expect::Affected(n), origin: Origin::Row(0), one: false }
}

/// A step that gives another count than it must rolls back every step before it; inside the
/// user's transaction only the Apply's own steps (its savepoint), and the transaction stays.
#[tokio::test]
async fn a_count_mismatch_rolls_back_the_apply_and_only_it() {
    let dir = Scratch::new("edit-mismatch");
    let path = dir.db("f.db", SHOP);
    let before = bytes(&path);
    let mut r = Read::open(&profile(&path), false).await;
    let steps = || {
        vec![
            write(r#"UPDATE "main"."items" SET "name" = 'x' WHERE "id" = 1"#, 1),
            write(r#"UPDATE "main"."items" SET "name" = 'y' WHERE "id" = 99"#, 1),
        ]
    };
    let failed = r.apply(steps()).await.unwrap_err();
    assert_eq!(failed, ApplyFailure { step: Some(1), why: ApplyError::Count { got: 0 } });
    assert_eq!(bytes(&path), before, "the first step is rolled back");

    r.run("BEGIN").await;
    r.run("INSERT INTO items(name) VALUES ('mine')").await;
    let failed = r.apply(steps()).await.unwrap_err();
    assert_eq!(failed.step, Some(1));
    let ok = r.apply(vec![write(r#"UPDATE "main"."items" SET "name" = 'z' WHERE "id" = 3"#, 1)]).await;
    assert!(ok.is_ok(), "{ok:?}");
    r.run("COMMIT").await;
    assert_eq!(one(&path, "SELECT group_concat(name, ',') FROM items"), "a,b,z,mine");
}

/// A read-only session refuses an Apply before anything runs.
#[tokio::test]
async fn a_read_only_session_refuses_an_apply() {
    let dir = Scratch::new("edit-ro");
    let path = dir.db("f.db", SHOP);
    let before = bytes(&path);
    let mut r = Read::open(&profile(&path), true).await;
    let failed = r.apply(vec![write(r#"DELETE FROM "main"."items""#, 3)]).await.unwrap_err();
    assert_eq!(failed, ApplyFailure { step: None, why: ApplyError::Db(DbError::ReadWriteRefused) });
    drop(r);
    assert_eq!(bytes(&path), before);
}

/// Text that holds a NUL, in a file whose text is UTF-16: an edit's statements (the value set
/// and the values that find the row, also under `BINARY` on a `NOCASE` column, so `A\0B` is
/// not found for `a\0b`) and the copy as SQL of the row, run back, write the text itself, byte
/// for byte, never its UTF-8 bytes read as UTF-16.
#[tokio::test]
async fn text_with_a_nul_is_written_whole_in_a_utf16_file() {
    let dir = Scratch::new("edit-utf16");
    let path = dir.db(
        "f.db",
        "PRAGMA encoding = 'UTF-16le';
         CREATE TABLE n(body TEXT COLLATE NOCASE, k INTEGER); CREATE TABLE copy(body TEXT, k INTEGER);
         INSERT INTO n VALUES ('a' || char(0) || 'b', 1), ('A' || char(0) || 'B', 1);",
    );
    assert_eq!(one(&path, "PRAGMA encoding"), "UTF-16le");
    let hex = |table: &str| one(&path, &format!("SELECT hex(CAST(body AS BLOB)) FROM {table} WHERE rowid = 1"));
    let mut r = Read::open(&profile(&path), false).await;
    let (t, rows) = r.target("n", "SELECT * FROM n ORDER BY rowid").await.unwrap();
    assert!(matches!(t.identity, Identity::Values { ref columns, .. } if columns == &[0, 1]), "{:?}", t.identity);
    assert_eq!(rows[0][0].as_deref(), Some("a\0b"));
    let (columns, _) = r.rows("SELECT * FROM n ORDER BY rowid").await;
    let mut b = EditBatch::new();
    b.set(&[(0, 0)], &text("c\0d"), |i| rows[i].clone());
    let applied = r.apply(steps(&t, &b, &columns, &[(0, 1)])).await;
    assert!(applied.as_ref().is_ok_and(|a| a.iter().all(|a| a.count == 1)), "{applied:?}");
    assert_eq!(hex("n"), "630000006400", "c, NUL, d in UTF-16LE");
    assert_eq!(one(&path, "SELECT hex(CAST(body AS BLOB)) FROM n WHERE rowid = 2"), "410000004200", "untouched");

    // The copy as SQL of the row read back, run on the file.
    let (columns, rows) = r.rows("SELECT * FROM n ORDER BY rowid LIMIT 1").await;
    let cols: Vec<Column> = columns.iter().map(|c| Column { name: &c.name, kind: Kind::of_column(c) }).collect();
    let row: Vec<Option<&str>> = rows[0].iter().map(|v| v.as_deref()).collect();
    let target = Target::Table { schema: "main", name: "copy", columns: vec!["body", "k"], overriding: false };
    let insert = sql_insert(D, &target, &cols, &[row]);
    r.run(&insert).await;
    assert_eq!(hex("copy"), "630000006400", "{insert}");
}

/// The explorer's statements to fill in: a place left in one, alone or beside a value, is refused and
/// changes no row, on a table with a primary key and on one without.
#[tokio::test]
async fn templates_change_no_row_until_they_are_filled_in() {
    let dir = Scratch::new("edit-templates");
    let sql = "CREATE TABLE keyed(id INT PRIMARY KEY, name TEXT, n NUMERIC(10, 2));
         CREATE TABLE loose(id INT, name TEXT, n NUMERIC(10, 2));";
    let path = dir.db("f.db", sql);
    let mut r = Read::open(&profile(&path), false).await;
    for name in ["keyed", "loose"] {
        let structure = r.structure(name).await;
        let run = async |sql: String| {
            let id = r.id();
            execute_in(&r.session, id, &[&sql], None, PagingMode::Hold);
            match answer(&mut r.rx, id).await.pop() {
                Some(DbEvent::Failed { error, .. }) => Err(error),
                Some(DbEvent::Page { rows, .. }) => Ok(rows),
                _ => Ok(Vec::new()),
            }
        };
        template_live::change_no_row_until_filled_in(D, "main", name, &structure, run).await;
    }
}
