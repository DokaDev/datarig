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
    EditFormat, PagingMode, ReadIn, Session, SessionRole, StorageClass,
};
use datarig_core::edit::{
    self, Choice, EditBatch, EditTarget, Expect, Facts, Identity, Origin, ReadOnly, Step, Value, count_statements,
};
use datarig_core::engine::{EngineId, Fact};
use datarig_core::export::{Column, Kind, SqlColumn, Target, sql_cells, sql_insert};
use datarig_core::results::Classes;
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
        let (columns, rows, _) = self.classed(sql).await;
        (columns, rows)
    }

    /// The rows of `sql` and the storage class of each value, as the app keeps them.
    async fn classed(&mut self, sql: &str) -> (Vec<ColumnMeta>, Vec<Vec<Cell>>, Classes) {
        let id = self.id();
        execute_in(&self.session, id, &[sql], None, PagingMode::Hold);
        let DbEvent::Classes { classes, .. } = next_any(&mut self.rx).await else { panic!("classes of {sql}") };
        let DbEvent::Page { columns: Some(columns), rows, more: false, .. } = next(&mut self.rx).await else {
            panic!("one page of {sql}")
        };
        (columns, rows, Classes::new(&classes))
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

    /// Where the session stands for changes to `t`.
    async fn place(&mut self, t: &EditTarget) -> Result<edit::Place, DbError> {
        let id = self.id();
        self.session.send(DbCommand::LoadPlace { id, asks: edit::place_of(t, &edit::Sqlite) });
        loop {
            if let DbEvent::Placed { id: got, result } = next(&mut self.rx).await {
                assert_eq!(got, id);
                return result;
            }
        }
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
    steps_classed(t, b, columns, matches, &|_, _, _| None)
}

/// [`steps`] with the storage class of each value as read, as the app gives them.
fn steps_classed(
    t: &EditTarget,
    b: &EditBatch,
    columns: &[ColumnMeta],
    matches: &[(usize, u64)],
    class: &dyn Fn(usize, usize, &str) -> Option<StorageClass>,
) -> Vec<Step> {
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
    let facts = Facts {
        class,
        whole: &whole,
        matches: &matches,
        choices: &choices,
        invalid: &invalid,
        text_in: None,
        invalid_for: b.revision(),
        zone: None,
    };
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
            class: &|_, _, _| None,
            whole: &whole,
            matches: &matches,
            choices: &BTreeMap::new(),
            invalid: &BTreeSet::new(),
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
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
    assert_eq!(&*planned[1].sql, r#"SELECT * FROM "main"."notes" WHERE 0"#);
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
        class: &|_, _, _| None,
        whole: &whole,
        matches: &none,
        choices: &BTreeMap::new(),
        invalid: &BTreeSet::new(),
        text_in: None,
        invalid_for: b.revision(),
        zone: None,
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

/// Values of every storage class, with those shown alike (`0x41` of a blob, of text and of text that is not
/// UTF-8, `Inf`, `1`), as SQL.
const VALUES: [&str; 16] = [
    "NULL",
    "1",
    "'1'",
    "2",
    "0.1",
    "1e300",
    "9e999",
    "'Inf'",
    "X'41FF'",
    "CAST(X'41FF' AS TEXT)",
    "'0x41FF'",
    "X'42'",
    "'0x42'",
    "''",
    "X''",
    "'a' || char(0)",
];

/// Whatever kind of value a changed cell held, and in a column of any type: an Apply (an update, a delete)
/// goes through when nothing changed, and writes nothing when another connection changed the value since it
/// was read, also to one that is shown the same.
#[tokio::test]
async fn no_value_changed_since_it_was_read_is_overwritten_whatever_it_is_shown_as() {
    for encoding in ["UTF-8", "UTF-16le", "UTF-16be"] {
        let dir = Scratch::new("edit-classes");
        let path = dir.db(
            "f.db",
            &format!("PRAGMA encoding = '{encoding}'; CREATE TABLE v(id INTEGER PRIMARY KEY, b BLOB, t TEXT, i INTEGER, n NUMERIC, r REAL, x);"),
        );
        let file = rusqlite::Connection::open(&path).unwrap();
        let mut r = Read::open(&profile(&path), false).await;
        let mut refused = 0;
        for (c, name) in [(1, "b"), (2, "t"), (3, "i"), (4, "n"), (5, "r"), (6, "x")] {
            let held = || -> (String, String) {
                let sql =
                    format!("SELECT typeof({name}), quote(CAST({name} AS BLOB)) || quote({name}) FROM v WHERE id = 1");
                file.query_row(&sql, [], |r| {
                    Ok((r.get(0)?, r.get_ref(1)?.as_bytes().map(|b| format!("{b:?}")).unwrap_or_default()))
                })
                .unwrap()
            };
            for old in VALUES {
                for (new, delete) in VALUES.iter().flat_map(|n| [(*n, false), (*n, true)]) {
                    // Text that is not UTF-8 can be put into a UTF-8 file only.
                    if encoding != "UTF-8" && (old.contains("CAST") || new.contains("CAST")) {
                        continue;
                    }
                    file.execute_batch(&format!("DELETE FROM v; INSERT INTO v(id, {name}) VALUES (1, {old})")).unwrap();
                    let was = held();
                    let sql = "SELECT * FROM v";
                    let (t, rows) = r.target("v", sql).await.unwrap();
                    let (columns, _, classes) = r.classed(sql).await;
                    let mut b = EditBatch::new();
                    if delete {
                        b.delete(&[0], |i| rows[i].clone())
                    } else {
                        b.set(&[(0, c)], &Value::Null, |i| rows[i].clone())
                    };
                    // Setting NULL where NULL is changes nothing.
                    if !delete && b.is_empty() {
                        continue;
                    }
                    let steps = steps_classed(&t, &b, &columns, &[], &|r, c, v| Some(classes.of(r, c, v)));
                    file.execute_batch(&format!("UPDATE v SET {name} = {new}")).unwrap();
                    let now = held();
                    let got = r.apply(steps).await;
                    let what = format!("{encoding} {name}: {old} then {new}, delete: {delete}");
                    if was == now {
                        assert!(got.is_ok(), "{what}: {got:?}");
                    } else {
                        assert_eq!(got.unwrap_err().why, ApplyError::Count { got: 0 }, "{what}");
                        assert_eq!(held(), now, "{what}");
                        refused += 1;
                    }
                }
            }
        }
        assert!(refused > 1000, "{refused}");
    }
}

/// A value too long for one statement is compared in pieces: an edit of it, and a delete of its row, goes
/// through when nothing changed, and a change of one byte anywhere is seen.
#[tokio::test]
async fn a_long_value_changed_since_it_was_read_is_not_overwritten() {
    for encoding in ["UTF-8", "UTF-16le"] {
        let dir = Scratch::new("edit-long");
        let path = dir.db(
            "f.db",
            &format!("PRAGMA encoding = '{encoding}'; CREATE TABLE v(id INTEGER PRIMARY KEY, x, t TEXT, y);"),
        );
        let file = rusqlite::Connection::open(&path).unwrap();
        let mut r = Read::open(&profile(&path), false).await;
        let blob = |change: &str| format!("CAST(replace(hex(zeroblob(200000)), '00', 'ab') AS BLOB){change}");
        let texts = "replace(hex(zeroblob(150000)), '00', '\u{C0BC}\u{1F600}')";
        // The value, and the same with one byte changed: at its start, within, at its end.
        let mut cases = Vec::new();
        for (value, len) in
            [(blob(""), 400_000), (texts.to_string(), 300_000), (format!("{texts} || char(0) || 'z'"), 300_000)]
        {
            for at in [1, len / 2, len] {
                let changed = format!("substr({value}, 1, {}) || 'Q' || substr({value}, {})", at - 1, at + 1);
                let changed = if value.starts_with("CAST") { format!("CAST({changed} AS BLOB)") } else { changed };
                cases.push((value.clone(), changed));
            }
            cases.push((value.clone(), value.clone()));
        }
        if encoding == "UTF-8" {
            let bad = |end: &str| format!("CAST(zeroblob(90000) || X'41FF{end}' AS TEXT)");
            cases.push((bad("42"), bad("43")));
            cases.push((bad("42"), bad("42")));
        }
        for (case, (value, then)) in cases.iter().enumerate() {
            for (name, c) in [("x", 1), ("t", 2)] {
                for delete in [false, true] {
                    // The other column is long as well.
                    file.execute_batch(&format!(
                        "DELETE FROM v; INSERT INTO v(id, {name}, y) VALUES (1, {value}, zeroblob(100000))"
                    ))
                    .unwrap();
                    let (t, rows) = r.target("v", "SELECT * FROM v").await.unwrap();
                    let (columns, _, classes) = r.classed("SELECT * FROM v").await;
                    let mut b = EditBatch::new();
                    if delete {
                        b.delete(&[0], |i| rows[i].clone())
                    } else {
                        b.set(&[(0, c)], &text("mine"), |i| rows[i].clone())
                    };
                    let steps = steps_classed(&t, &b, &columns, &[], &|r, c, v| Some(classes.of(r, c, v)));
                    let most = steps.iter().map(|s| s.sql.len()).max().unwrap();
                    assert!(most < 256 * 1024, "{most}");
                    file.execute(&format!("UPDATE v SET {name} = {then}"), []).unwrap();
                    let same: bool =
                        file.query_row(&format!("SELECT {name} IS ({value}) FROM v"), [], |r| r.get(0)).unwrap();
                    assert_eq!(same, value == then);
                    let got = r.apply(steps).await;
                    let what = format!("{encoding} {name}, case {case}, delete: {delete}");
                    match same {
                        true => assert!(got.is_ok(), "{what}: {got:?}"),
                        false => assert_eq!(got.unwrap_err().why, ApplyError::Count { got: 0 }, "{what}"),
                    }
                }
            }
        }
    }
}

/// A row of a table without a key is found by its values that compare exactly. The others are compared as well.
#[tokio::test]
async fn a_row_without_a_key_changed_since_it_was_read_is_not_overwritten() {
    for unique in ["", "CREATE UNIQUE INDEX u ON v(a);"] {
        let dir = Scratch::new("edit-keyless");
        let path = dir.db("f.db", &format!("CREATE TABLE v(a TEXT, n INTEGER, b BLOB, r REAL, x); {unique}"));
        let file = rusqlite::Connection::open(&path).unwrap();
        let mut r = Read::open(&profile(&path), false).await;
        for (c, name) in [(2, "b"), (3, "r"), (4, "x")] {
            for (old, new) in VALUES.iter().flat_map(|old| VALUES.iter().map(move |new| (*old, *new))) {
                for delete in [false, true] {
                    file.execute_batch(&format!("DELETE FROM v; INSERT INTO v(a, n, {name}) VALUES ('p', 1, {old})"))
                        .unwrap();
                    let (t, rows) = r.target("v", "SELECT * FROM v").await.unwrap();
                    assert!(matches!(t.identity, Identity::Values { .. }), "{:?}", t.identity);
                    let (columns, _, classes) = r.classed("SELECT * FROM v").await;
                    let mut b = EditBatch::new();
                    match delete {
                        true => b.delete(&[0], |i| rows[i].clone()),
                        false => b.set(&[(0, c)], &text("7"), |i| rows[i].clone()),
                    };
                    if b.is_empty() {
                        continue;
                    }
                    let class = |r: usize, c: usize, v: &str| Some(classes.of(r, c, v));
                    let steps = steps_classed(&t, &b, &columns, &[(0, 1)], &class);
                    file.execute_batch(&format!(
                        "CREATE TEMP TABLE was AS SELECT {name} AS w, typeof({name}) AS k FROM v"
                    ))
                    .unwrap();
                    file.execute(&format!("UPDATE v SET {name} = {new}"), []).unwrap();
                    let kept: bool = file
                        .query_row(
                            &format!(
                                "SELECT typeof({name}) = k AND CAST({name} AS BLOB) IS CAST(w AS BLOB) FROM v, was"
                            ),
                            [],
                            |r| r.get(0),
                        )
                        .unwrap();
                    file.execute_batch("DROP TABLE was").unwrap();
                    let got = r.apply(steps).await;
                    let what = format!("{name}: {old} then {new}, delete: {delete}");
                    match kept {
                        true => assert!(got.is_ok(), "{what}: {got:?}"),
                        false => assert_eq!(got.unwrap_err().why, ApplyError::Count { got: 0 }, "{what}"),
                    }
                }
            }
        }
    }
}

/// A row that is found by its values may be gone, and another one there with the same values in what compares
/// exactly: an edit of any column does not go to that one, nor a delete. A primary key that is NULL finds no row
/// either: it may be NULL in many.
#[tokio::test]
async fn another_row_is_never_changed_in_place_of_the_one_read() {
    let dir = Scratch::new("edit-other");
    let path = dir.db(
        "f.db",
        "CREATE TABLE plain(a TEXT, n INTEGER, r REAL, x); CREATE TABLE keyed(a TEXT PRIMARY KEY, n INTEGER, r REAL, x);",
    );
    let file = rusqlite::Connection::open(&path).unwrap();
    let mut r = Read::open(&profile(&path), false).await;
    for (table, a) in [("plain", "'p'"), ("plain", "NULL"), ("keyed", "NULL")] {
        for (mine, other) in [("1.5, 'x'", "2.5, 'x'"), ("1.5, 1", "1.5, '1'"), ("1.5, X'61'", "1.5, 'a'")] {
            for set in [Some(1), Some(2), None] {
                for gone in [true, false] {
                    file.execute_batch(&format!("DELETE FROM {table}; INSERT INTO {table} VALUES ({a}, 1, {mine})"))
                        .unwrap();
                    let (t, rows) = r.target(table, &format!("SELECT * FROM {table}")).await.unwrap();
                    let (columns, _, classes) = r.classed(&format!("SELECT * FROM {table}")).await;
                    let mut b = EditBatch::new();
                    match set {
                        Some(c) => b.set(&[(0, c)], &text("7"), |i| rows[i].clone()),
                        None => b.delete(&[0], |i| rows[i].clone()),
                    };
                    let steps = steps_classed(&t, &b, &columns, &[(0, 1)], &|r, c, v| Some(classes.of(r, c, v)));
                    if gone {
                        file.execute_batch(&format!(
                            "DELETE FROM {table}; INSERT INTO {table} VALUES ({a}, 1, {other})"
                        ))
                        .unwrap();
                    }
                    let got = r.apply(steps).await;
                    let what = format!("{table} {a}: {mine} then {other}, set: {set:?}, gone: {gone}");
                    match gone {
                        true => assert_eq!(got.unwrap_err().why, ApplyError::Count { got: 0 }, "{what}"),
                        false => assert!(got.is_ok(), "{what}: {got:?}"),
                    }
                }
            }
        }
    }
}

/// A long text that fits into a statement is compared whole, also after a NUL, and once more as it is written:
/// a trigger of the Apply's own that changed it meanwhile stops the Apply.
#[tokio::test]
async fn a_text_that_fits_into_a_statement_is_compared_whole() {
    let dir = Scratch::new("edit-whole");
    let long = "replace(hex(zeroblob(35000)), '0', 'a') || char(0) || 'z'";
    let path = dir.db("f.db", "CREATE TABLE v(id INTEGER PRIMARY KEY, t TEXT);");
    let file = rusqlite::Connection::open(&path).unwrap();
    let mut r = Read::open(&profile(&path), false).await;
    let trigger = "CREATE TRIGGER t AFTER UPDATE ON v WHEN new.id = 1 BEGIN UPDATE v SET t = 'its' WHERE id = 2; END";
    for (delete, then, passes) in [
        (false, "", true),
        (true, "", true),
        (false, "UPDATE v SET t = replace(hex(zeroblob(35000)), '0', 'a') || char(0) || 'Q' WHERE id = 2", false),
        (true, "UPDATE v SET t = replace(hex(zeroblob(35000)), '0', 'a') || char(0) || 'Q' WHERE id = 2", false),
        (false, trigger, false),
    ] {
        file.execute_batch(&format!("DELETE FROM v; INSERT INTO v VALUES (1, 'a'), (2, {long})")).unwrap();
        let (t, rows) = r.target("v", "SELECT * FROM v").await.unwrap();
        let (columns, _, classes) = r.classed("SELECT * FROM v").await;
        let mut b = EditBatch::new();
        match delete {
            true => b.delete(&[1], |i| rows[i].clone()),
            false => b.set(&[(0, 1), (1, 1)], &text("mine"), |i| rows[i].clone()),
        };
        let steps = steps_classed(&t, &b, &columns, &[], &|r, c, v| Some(classes.of(r, c, v)));
        file.execute_batch(then).unwrap();
        let got = r.apply(steps).await;
        assert_eq!(got.is_ok(), passes, "{then}, delete: {delete}: {got:?}");
    }
}

/// A table of as many columns as the library takes: its rows are changed and deleted, with a key and without
/// one, and a change of one column is seen.
#[tokio::test]
async fn a_row_of_very_many_columns_is_changed_and_deleted() {
    for (ty, value) in [("", "1"), ("BLOB", "X'01'"), ("REAL", "1.5"), ("TEXT", "'a'"), ("INTEGER", "7")] {
        for key in ["id INTEGER PRIMARY KEY", "id INTEGER"] {
            let dir = Scratch::new("edit-wide");
            let names: Vec<String> = (0..1900).map(|i| format!("c{i}")).collect();
            let types = names.iter().map(|n| format!("{n} {ty}")).collect::<Vec<_>>().join(", ");
            let path = dir.db("f.db", &format!("CREATE TABLE v({key}, {types});"));
            let file = rusqlite::Connection::open(&path).unwrap();
            let mut r = Read::open(&profile(&path), false).await;
            for (delete, change) in [(false, false), (false, true), (true, false), (true, true)] {
                let values = vec![value; names.len()].join(", ");
                file.execute_batch(&format!("DELETE FROM v; INSERT INTO v VALUES (1, {values})")).unwrap();
                let (t, rows) = r.target("v", "SELECT * FROM v").await.unwrap();
                let (meta, _, classes) = r.classed("SELECT * FROM v").await;
                let mut b = EditBatch::new();
                let all: Vec<(usize, usize)> = (1..=names.len()).map(|c| (0, c)).collect();
                match delete {
                    true => b.delete(&[0], |i| rows[i].clone()),
                    false => b.set(&all, &Value::Null, |i| rows[i].clone()),
                };
                let class = |r: usize, c: usize, v: &str| Some(classes.of(r, c, v));
                let steps = steps_classed(&t, &b, &meta, &[(0, 1)], &class);
                if change {
                    file.execute("UPDATE v SET c1700 = NULL", []).unwrap();
                }
                let got = r.apply(steps).await;
                assert_eq!(got.is_ok(), !change, "{ty} {key}, delete: {delete}: {got:?}");
            }
        }
    }
}

/// Many texts that are too long together for one statement: the row can be changed and deleted, and a change of
/// one of them is seen, with a key and without one.
#[tokio::test]
async fn a_row_of_many_long_texts_is_changed_and_deleted() {
    for (columns, value) in [
        (5, "replace(hex(zeroblob(15000)), '0', 'a')"),
        (4, "replace(hex(zeroblob(16000)), '0', char(39))"),
        (100, "replace(hex(zeroblob(1500)), '0', 'a')"),
        (3, "replace(hex(zeroblob(30000)), '0', 'a')"),
    ] {
        for key in ["PRIMARY KEY", ""] {
            let dir = Scratch::new("edit-many");
            let names: Vec<String> = (0..columns).map(|i| format!("c{i}")).collect();
            let list = names.join(", ");
            let types = names.iter().map(|n| format!("{n} TEXT")).collect::<Vec<_>>().join(", ");
            let path = dir.db("f.db", &format!("CREATE TABLE v(id INTEGER {key}, {types});"));
            let file = rusqlite::Connection::open(&path).unwrap();
            let mut r = Read::open(&profile(&path), false).await;
            for (delete, change) in [(false, false), (false, true), (true, false), (true, true)] {
                let values = vec![value; columns].join(", ");
                file.execute_batch(&format!("DELETE FROM v; INSERT INTO v(id, {list}) VALUES (1, {values})")).unwrap();
                let (t, rows) = r.target("v", "SELECT * FROM v").await.unwrap();
                let (meta, _, classes) = r.classed("SELECT * FROM v").await;
                let mut b = EditBatch::new();
                let all: Vec<(usize, usize)> = (1..=columns).map(|c| (0, c)).collect();
                match delete {
                    true => b.delete(&[0], |i| rows[i].clone()),
                    false => b.set(&all, &text("mine"), |i| rows[i].clone()),
                };
                let steps = steps_classed(&t, &b, &meta, &[(0, 1)], &|r, c, v| Some(classes.of(r, c, v)));
                if change {
                    file.execute(&format!("UPDATE v SET c{} = c0 || 'x'", columns - 1), []).unwrap();
                }
                let got = r.apply(steps).await;
                assert_eq!(got.is_ok(), !change, "{columns} of {value}, {key} delete: {delete}: {got:?}");
            }
        }
    }
}

/// What a trigger of the Apply's own writes changes in another of its rows is no change of others.
#[tokio::test]
async fn a_change_by_the_applys_own_trigger_is_none_of_others() {
    let dir = Scratch::new("edit-trigger");
    let path = dir.db(
        "f.db",
        "CREATE TABLE v(id INTEGER PRIMARY KEY, x BLOB); INSERT INTO v VALUES (1, X'01'), (2, X'02');
         CREATE TRIGGER t AFTER UPDATE ON v WHEN new.id = 1 BEGIN UPDATE v SET x = X'FF' WHERE id = 2; END;",
    );
    let mut r = Read::open(&profile(&path), false).await;
    let (t, rows) = r.target("v", "SELECT * FROM v").await.unwrap();
    let (columns, _, classes) = r.classed("SELECT * FROM v").await;
    let mut b = EditBatch::new();
    b.set(&[(0, 1), (1, 1)], &text("0x0A"), |i| rows[i].clone());
    r.apply(steps_classed(&t, &b, &columns, &[], &|r, c, v| Some(classes.of(r, c, v)))).await.unwrap();
    assert_eq!(one(&path, "SELECT group_concat(hex(x)) FROM v"), "0A,0A");
}

/// Half a surrogate pair at the end of a text in a UTF-16 file is given as text that is not UTF-8: the row
/// is found again in either byte order.
#[tokio::test]
async fn text_with_half_a_pair_in_a_utf16_file_is_found_again() {
    for (encoding, bytes) in [("UTF-16le", "X'41003DD8'"), ("UTF-16be", "X'0041D83D'")] {
        let dir = Scratch::new("edit-half");
        let path = dir.db(
            "f.db",
            &format!(
                "PRAGMA encoding = '{encoding}'; CREATE TABLE v(id INTEGER PRIMARY KEY, t TEXT);
                 INSERT INTO v VALUES (1, CAST({bytes} AS TEXT));"
            ),
        );
        let mut r = Read::open(&profile(&path), false).await;
        let (t, rows) = r.target("v", "SELECT * FROM v").await.unwrap();
        let (columns, _, classes) = r.classed("SELECT * FROM v").await;
        assert_eq!(classes.of(0, 1, rows[0][1].as_deref().unwrap()), StorageClass::TextNotUtf8);
        let mut b = EditBatch::new();
        b.set(&[(0, 1)], &text("z"), |i| rows[i].clone());
        let steps = steps_classed(&t, &b, &columns, &[], &|r, c, v| Some(classes.of(r, c, v)));
        r.apply(steps).await.unwrap();
        assert_eq!(one(&path, "SELECT t FROM v"), "z");
    }
}

/// A real is compared by the shortest text that reads back as it: the library reads every one of them as
/// the same double, so no row that nobody changed is refused.
#[test]
fn the_library_reads_a_reals_shortest_text_as_the_same_double() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE r(v REAL)").unwrap();
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut wrong = Vec::new();
    let rounds = std::env::var("DATARIG_REAL_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(20_000);
    for i in 0..rounds {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let f = match i % 3 {
            0 => f64::from_bits(seed),
            1 => (seed % 10_000_000) as f64 / 1000.0,
            _ => (seed >> 11) as f64 / (1u64 << 53) as f64,
        };
        if !f.is_finite() {
            continue;
        }
        let read: f64 = db.query_row(&format!("SELECT {f:?}"), [], |r| r.get(0)).unwrap();
        if read.to_bits() != f.to_bits() && read != f {
            wrong.push(format!("{f:?} read as {read:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {rounds}: {:?}", wrong.len(), &wrong[..wrong.len().min(5)]);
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
        alone: false,
        joins: None,
    };
    let failed = r.apply(vec![step]).await.unwrap_err();
    assert!(matches!(failed, ApplyFailure { step: None, why: ApplyError::Db(DbError::LockTimeout(_)) }), "{failed:?}");
    other.execute_batch("ROLLBACK").unwrap();
    assert_eq!(bytes(&path), before);
}

fn write(sql: &str, n: u64) -> Step {
    Step { sql: sql.into(), expect: Expect::Affected(n), origin: Origin::Row(0), one: false, alone: false, joins: None }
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

/// What an Apply on another session than the one that read the rows comes to.
#[derive(Debug, PartialEq, Eq)]
enum Comes {
    Applied,
    /// This fact is another one.
    Other(&'static str),
    Hidden(edit::Hidden),
    NoTable,
}

impl Comes {
    fn of(result: Result<Vec<AppliedStep>, ApplyFailure>, names: &[&'static str]) -> Comes {
        match result {
            Ok(_) => Comes::Applied,
            Err(ApplyFailure { step: Some(0), why: ApplyError::Moved(why) }) => match why {
                edit::Moved::NoTable => Comes::NoTable,
                edit::Moved::Hidden(h) => Comes::Hidden(h),
                edit::Moved::Other { name, was, now } => {
                    let known = names.iter().find(|n| **n == name);
                    Comes::Other(known.unwrap_or_else(|| panic!("{name}: {was:?}, {now:?}")))
                }
            },
            Err(failed) => panic!("{failed:?}"),
        }
    }
}

/// Another program makes the table of file `path` again: the same text and the same rows, and another table.
fn made_again(path: &std::path::Path) {
    let conn = rusqlite::Connection::open(path).unwrap();
    let sql: String = conn.query_row("SELECT sql FROM sqlite_master WHERE name = 'items'", [], |r| r.get(0)).unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE zz AS SELECT * FROM items; DROP TABLE items; {sql}; INSERT INTO items SELECT * FROM zz; DROP TABLE zz"
    ))
    .unwrap();
}

/// Changes go out on another session only where it stands as the one did that read the rows: in the same file, not in
/// one that took its place, with the same table and settings. A temporary trigger is gone with its session.
#[tokio::test]
async fn another_session_applies_changes_only_where_it_stands_the_same() {
    use Comes::{Applied, Other};
    let trigger = "CREATE TEMP TRIGGER g AFTER DELETE ON main.items BEGIN SELECT 1; END";
    // What the first session runs, what the other one runs, and what it comes to.
    let cases = [
        ("", "", Applied),
        ("", "PRAGMA foreign_keys = OFF", Other("foreign_keys")),
        ("", "PRAGMA recursive_triggers = ON", Other("recursive_triggers")),
        ("", "PRAGMA cache_size = 100", Applied),
        ("", "ALTER TABLE items ADD COLUMN w", Other("table")),
        ("", "CREATE INDEX i ON items (name)", Other("definition")),
        ("", "DROP TABLE items", Comes::NoTable),
        ("", "made again", Other("schema_version")),
        // Before it was asked where it stands, and after the rows were read.
        ("made again", "", Other("schema_version")),
        // Nothing tells a `VACUUM` from it. Rows that another program writes are no such change.
        ("", "VACUUM", Other("schema_version")),
        ("", "INSERT INTO items (id, name) VALUES (70, 'x')", Applied),
        (trigger, "", Other("temporary triggers")),
        (trigger, trigger, Applied),
        ("", "another file", Other("file")),
    ];
    for (first, before, comes) in cases {
        let dir = Scratch::new("edit-place");
        let path = dir.db("f.db", SHOP);
        let cfg = profile(&path);
        let mut e = Read::open(&cfg, false).await;
        if !first.is_empty() && first != "made again" {
            e.run(first).await;
        }
        let select = "SELECT * FROM items ORDER BY id";
        let (columns, rows) = e.rows(select).await;
        let (t, _) = e.target("items", select).await.unwrap();
        // The rows that count are the last ones read.
        assert_eq!(e.rows(select).await.1, rows);
        if first == "made again" {
            made_again(&path);
        }
        let mut b = EditBatch::new();
        b.delete(&[0], |r| rows[r].clone());
        let steps = steps(&t, &b, &columns, &[]);
        let place = e.place(&t).await.expect("a place");
        drop(e);
        if before == "another file" {
            let copy = path.with_extension("copy");
            std::fs::copy(&path, &copy).unwrap();
            std::fs::rename(&copy, &path).unwrap();
        }
        let mut e = Read::open(&cfg, false).await;
        if before == "made again" {
            made_again(&path);
        } else if !before.is_empty() && before != "another file" {
            e.run(before).await;
        }
        let all = [vec![std::sync::Arc::new(place).step(steps[0].origin)], steps].concat();
        let names = [
            "foreign_keys",
            "recursive_triggers",
            "table",
            "definition",
            "schema_version",
            "temporary triggers",
            "file",
        ];
        assert_eq!(Comes::of(e.apply(all).await, &names), comes, "{first}, {before}");
        if comes != Comes::NoTable {
            let left = one(&path, "SELECT CAST(count(*) AS TEXT) FROM items WHERE id = 1");
            assert_eq!(left, if comes == Applied { "0" } else { "1" }, "{first}, {before}");
        }
    }
}
