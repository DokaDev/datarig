use super::*;
use datarig_core::driver::keys::KeyMarks;
use datarig_core::driver::structure::FkAction;
use datarig_core::relations::{self, Card};

/// Column `cid` named `name`: nullable, not generated, in no primary key.
fn col(cid: i64, name: &str, type_name: &str) -> XColumn {
    XColumn { cid, name: name.into(), type_name: type_name.into(), not_null: false, default: None, pk: 0, hidden: 0 }
}

fn not_null(mut c: XColumn) -> XColumn {
    c.not_null = true;
    c
}

/// Column `c` at place `pk` (from 1) of the primary key.
fn in_pk(mut c: XColumn, pk: i64) -> XColumn {
    c.pk = pk;
    c
}

fn index(name: &str, origin: &str, partial: bool, keys: &[(i64, &str)]) -> (XIndex, Vec<XKey>) {
    let ix = XIndex { name: name.into(), unique: true, origin: origin.into(), partial };
    let keys =
        keys.iter().map(|(cid, coll)| XKey { cid: *cid, name: None, desc: false, collation: Some(coll.to_string()) });
    (ix, keys.collect())
}

fn fk(columns: &[&str], table: &str, ref_columns: &[&str]) -> ForeignKey {
    ForeignKey {
        name: String::new(),
        columns: columns.iter().map(|c| c.to_string()).collect(),
        ref_schema: SCHEMA.into(),
        ref_table: table.into(),
        ref_columns: ref_columns.iter().map(|c| c.to_string()).collect(),
        on_delete: FkAction::NoAction,
        on_update: FkAction::NoAction,
        definition: String::new(),
    }
}

fn table(id: u32, name: &str, sql: &str, columns: Vec<XColumn>) -> Listed {
    Listed {
        id,
        name: name.into(),
        view: false,
        sql: Some(sql.into()),
        columns,
        indexes: Vec::new(),
        foreign: Vec::new(),
    }
}

fn links(k: &KeyCatalog) -> &[Link] {
    match k.links() {
        Links::Read(l) => l,
        Links::NotRead => panic!("the links are read"),
    }
}

#[test]
fn the_state_follows_the_connections_foreign_keys() {
    assert_eq!(link_state(true), LinkState::CheckedOnWrite);
    assert_eq!(link_state(false), LinkState::Declared);
}

/// The marks are what they were before the links were read: every primary key column, every
/// foreign key column, every column of a unique index on whole columns with no `WHERE` (one
/// whose collation differs from the column's too), every generated column; views are views.
#[test]
fn marks_stay_as_they_were() {
    let mut t = table(
        0,
        "t",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, c TEXT COLLATE NOCASE, p INTEGER REFERENCES p, g AS (id * 2))",
        vec![in_pk(col(0, "id", "INTEGER"), 1), col(1, "c", "TEXT"), col(2, "p", "INTEGER"), col(3, "g", "")],
    );
    t.columns[3].hidden = 2;
    t.indexes = vec![index("t_c", "c", false, &[(1, "BINARY")]), index("t_part", "c", true, &[])];
    t.foreign = vec![fk(&["P"], "p", &["id"])];
    let mut v = table(1, "v", "CREATE VIEW v AS SELECT 1", vec![col(0, "x", "")]);
    v.view = true;
    let k = catalog(vec![t, v], true);
    let marks: Vec<KeyMarks> = k.table(0).unwrap().columns.values().map(|c| c.marks).collect();
    let m = |pk, fk, unique| KeyMarks { pk, fk, unique };
    assert_eq!(marks, [m(true, false, false), m(false, false, true), m(false, true, false), m(false, false, false)]);
    assert_eq!(k.table(0).unwrap().columns[&3].generated, Generated::Expression);
    assert!(k.table(1).unwrap().view);
    assert_eq!(k.table(1).unwrap().key_sets, None, "a view has no keys");
}

#[test]
fn a_link_keeps_its_columns_in_the_keys_order_and_names_its_target() {
    let mut child = table(
        1,
        "child",
        "CREATE TABLE child(id INT, b INT, a INT, FOREIGN KEY (a, b) REFERENCES parent(x, y))",
        vec![col(0, "id", "INT"), col(1, "b", "INT"), col(2, "a", "INT")],
    );
    child.foreign = vec![fk(&["a", "b"], "parent", &["x", "y"]), fk(&["id"], "Nowhere", &["id"])];
    let k = catalog(vec![child], false);
    let l = links(&k);
    assert_eq!(l.len(), 2);
    assert_eq!(
        l[0],
        Link {
            name: None,
            table: 1,
            columns: vec![2, 1],
            target: LinkTarget::Named {
                schema: "main".into(),
                table: "parent".into(),
                columns: vec!["x".into(), "y".into()]
            },
            state: LinkState::Declared,
            types: TypesAlike::BOTH,
        }
    );
    assert_eq!(k.names(), NameRule::Sqlite);
    assert!(k.every_table(), "the file lists every table: a name it lacks is missing");
}

/// The rowid's alias is never NULL; a `WITHOUT ROWID` table's primary key reads `NOT NULL`
/// already; an `INTEGER PRIMARY KEY DESC` (an index of its own) or an `INT PRIMARY KEY` is no
/// alias and stays as declared.
#[test]
fn not_null_as_declared_and_for_the_rowids_alias() {
    let alias = table(
        0,
        "a",
        "CREATE TABLE a(id INTEGER PRIMARY KEY, x)",
        vec![in_pk(col(0, "id", "INTEGER"), 1), col(1, "x", "")],
    );
    let mut desc =
        table(1, "d", "CREATE TABLE d(id INTEGER PRIMARY KEY DESC)", vec![in_pk(col(0, "id", "INTEGER"), 1)]);
    desc.indexes = vec![index("sqlite_autoindex_d_1", "pk", false, &[(0, "BINARY")])];
    let int = table(2, "i", "CREATE TABLE i(id INT PRIMARY KEY)", vec![in_pk(col(0, "id", "INT"), 1)]);
    let mut wr = table(
        3,
        "w",
        "CREATE TABLE w(a INT, b INT NOT NULL, PRIMARY KEY (a)) WITHOUT ROWID",
        vec![in_pk(not_null(col(0, "a", "INT")), 1), not_null(col(1, "b", "INT"))],
    );
    wr.indexes = vec![index("sqlite_autoindex_w_1", "pk", false, &[(0, "BINARY")])];
    let k = catalog(vec![alias, desc, int, wr], true);
    let nn = |id: u32| -> Vec<Option<bool>> { k.table(id).unwrap().columns.values().map(|c| c.not_null).collect() };
    assert_eq!(nn(0), [Some(true), Some(false)]);
    assert_eq!(nn(1), [Some(false)]);
    assert_eq!(nn(2), [Some(false)]);
    assert_eq!(nn(3), [Some(true), Some(true)]);
}

#[test]
fn a_column_compares_by_the_last_collate_of_its_definition() {
    let t = table(
        0,
        "t",
        "CREATE TABLE t(a TEXT, b TEXT COLLATE nocase, c TEXT COLLATE NOCASE COLLATE BINARY, \
         d TEXT CHECK (d COLLATE NOCASE <> 'x'), \"E\" TEXT COLLATE \"RTRIM\")",
        vec![col(0, "a", "TEXT"), col(1, "b", "TEXT"), col(2, "c", "TEXT"), col(3, "d", "TEXT"), col(4, "e", "TEXT")],
    );
    let fts = table(1, "docs", "CREATE VIRTUAL TABLE docs USING fts5(title, body)", vec![col(0, "title", "")]);
    let k = catalog(vec![t, fts], true);
    let coll: Vec<Option<Collation>> = k.table(0).unwrap().columns.values().map(|c| c.collation.clone()).collect();
    let named = |n: &str| Some(Collation::Named(n.into()));
    assert_eq!(coll, [named("BINARY"), named("NOCASE"), named("BINARY"), named("BINARY"), named("RTRIM")]);
    assert_eq!(k.table(1).unwrap().columns[&0].collation, None, "a virtual table's list is no column list");
}

/// The primary key in its order; unique indexes on whole columns with no `WHERE`, each in its
/// order, when each key compares as its column does. A table without a declared primary key
/// has none (its rowid is no column).
#[test]
fn key_sets_from_the_primary_key_and_unique_indexes() {
    let mut t = table(
        0,
        "t",
        "CREATE TABLE t(a INT, b INT, c TEXT COLLATE NOCASE, d TEXT, e, PRIMARY KEY (b, a))",
        vec![
            in_pk(col(0, "a", "INT"), 2),
            in_pk(col(1, "b", "INT"), 1),
            col(2, "c", "TEXT"),
            col(3, "d", "TEXT"),
            col(4, "e", ""),
        ],
    );
    t.indexes = vec![
        index("sqlite_autoindex_t_1", "pk", false, &[(1, "BINARY"), (0, "BINARY")]),
        index("t_dc", "c", false, &[(3, "BINARY"), (2, "NOCASE")]),
        index("t_c_bin", "c", false, &[(2, "BINARY")]),
        index("t_d_nocase", "c", false, &[(3, "nocase")]),
        index("t_part", "c", true, &[]),
        index("t_expr", "c", false, &[(-2, "BINARY")]),
    ];
    let none = table(1, "n", "CREATE TABLE n(x)", vec![col(0, "x", "")]);
    let k = catalog(vec![t, none], true);
    assert_eq!(k.table(0).unwrap().key_sets, Some(KeySets { primary: Some(vec![1, 0]), unique: vec![vec![3, 2]] }));
    assert_eq!(k.table(1).unwrap().key_sets, Some(KeySets::default()));
}

/// A key whose column's collation is not known counts only on a `BINARY` index; a primary key
/// whose index compares by another collation than its column's is no key set.
#[test]
fn a_key_of_an_unknown_or_other_collation_is_left_out() {
    let mut odd = table(
        0,
        "odd",
        "CREATE TABLE odd(c TEXT COLLATE NOCASE, PRIMARY KEY (c COLLATE BINARY))",
        vec![in_pk(col(0, "c", "TEXT"), 1)],
    );
    odd.indexes = vec![index("sqlite_autoindex_odd_1", "pk", false, &[(0, "BINARY")])];
    let mut unread = table(1, "u", "", vec![col(0, "a", ""), col(1, "b", "")]);
    unread.sql = None;
    unread.indexes = vec![index("u_a", "c", false, &[(0, "BINARY")]), index("u_b", "c", false, &[(1, "NOCASE")])];
    let k = catalog(vec![odd, unread], true);
    assert_eq!(k.table(0).unwrap().key_sets, Some(KeySets::default()));
    assert_eq!(k.table(1).unwrap().key_sets, Some(KeySets { primary: None, unique: vec![vec![0]] }));
    assert!(k.table(1).unwrap().columns[&1].marks.unique, "the mark stays");
}

/// A one-to-one link whose collations are read: the child's side is `ZeroOrOne`.
#[test]
fn a_one_to_one_link_reads_zero_or_one_on_the_child() {
    let users =
        table(0, "users", "CREATE TABLE users(id INTEGER PRIMARY KEY)", vec![in_pk(col(0, "id", "INTEGER"), 1)]);
    let mut profiles = table(
        1,
        "profiles",
        "CREATE TABLE profiles(user_id INTEGER PRIMARY KEY REFERENCES Users)",
        vec![in_pk(col(0, "user_id", "INTEGER"), 1)],
    );
    profiles.foreign = vec![fk(&["user_id"], "users", &["id"])];
    let k = catalog(vec![users, profiles], true);
    let g = relations::build(&k).expect("the links are read");
    let m = g.edges()[0].multiplicity;
    assert_eq!((m.parent, m.child), (Card::One, Card::ZeroOrOne));
    assert_eq!(m.unknown, relations::Unknown::default());
}

/// SQLite converts a child's value to its parent column's affinity before it looks the parent
/// up: under a unique `TEXT` child key, `'1'` and `'01'` both reference the parent's `1`. Such a
/// link compares by no known rule (the child's side reads `Many`); one of the same affinity
/// keeps its collations.
#[test]
fn a_link_across_affinities_has_no_known_comparison() {
    let child = |id: u32, ty: &str| {
        let mut t = table(
            id,
            &format!("ch{id}"),
            &format!("CREATE TABLE ch{id}(pid {ty} NOT NULL UNIQUE REFERENCES p(id))"),
            vec![not_null(col(0, "pid", ty))],
        );
        t.indexes = vec![index(&format!("sqlite_autoindex_ch{id}_1"), "u", false, &[(0, "BINARY")])];
        t.foreign = vec![fk(&["pid"], "p", &["id"])];
        t
    };
    let int = table(0, "p", "CREATE TABLE p(id INTEGER PRIMARY KEY)", vec![in_pk(col(0, "id", "INTEGER"), 1)]);
    let k = catalog(vec![int, child(1, "TEXT")], true);
    assert_eq!(k.table(1).unwrap().columns[&0].collation, None);
    assert_eq!(k.table(0).unwrap().columns[&0].collation, Some(Collation::Named("BINARY".into())));
    let m = relations::build(&k).unwrap().edges()[0].multiplicity;
    assert_eq!((m.parent, m.child), (Card::One, Card::Many));
    assert!(m.unknown.comparison);

    let mut text = table(0, "p", "CREATE TABLE p(id TEXT PRIMARY KEY)", vec![in_pk(not_null(col(0, "id", "TEXT")), 1)]);
    text.indexes = vec![index("sqlite_autoindex_p_1", "pk", false, &[(0, "BINARY")])];
    let k = catalog(vec![text, child(1, "VARCHAR(10)")], true);
    let m = relations::build(&k).unwrap().edges()[0].multiplicity;
    assert_eq!((m.parent, m.child), (Card::One, Card::ZeroOrOne));
    assert_eq!(m.unknown, relations::Unknown::default());
}

/// `ANY` keeps a value as it comes in a `STRICT` table and turns text into a number in any other:
/// between the two a link compares by no known rule; between two of a kind it does.
#[test]
fn any_compares_alike_only_where_both_tables_are_strict_or_neither_is() {
    let known = |parent: &str, child: &str| {
        let mut p = table(0, "p", &format!("CREATE TABLE p(id ANY UNIQUE) {parent}"), vec![col(0, "id", "ANY")]);
        p.indexes = vec![index("sqlite_autoindex_p_1", "u", false, &[(0, "BINARY")])];
        let sql = format!("CREATE TABLE c(strict ANY CHECK (strict <> 1) REFERENCES p(id)) {child}");
        let mut c = table(1, "c", &sql, vec![col(0, "strict", "ANY")]);
        c.foreign = vec![fk(&["strict"], "p", &["id"])];
        catalog(vec![p, c], true).table(1).unwrap().columns[&0].collation.is_some()
    };
    assert!(!known("STRICT", ""));
    assert!(!known("", "strict"));
    assert!(known("STRICT", "STRICT"));
    assert!(known("", ""));
}

/// The connect key read on a real (in-memory) database with `foreign_keys` off and on.
mod read {
    use super::super::super::keys;
    use datarig_core::driver::keys::{KeyCatalog, LinkState, Links};
    use datarig_core::relations::{self, Card};
    use rusqlite::Connection;

    fn read(foreign_keys: bool) -> KeyCatalog {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE users(id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE);
             CREATE TABLE orders(id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id));",
        )
        .unwrap();
        conn.pragma_update(None, "foreign_keys", foreign_keys).unwrap();
        keys(&conn).unwrap()
    }

    fn state_and_parent(k: &KeyCatalog) -> (LinkState, Card) {
        let Links::Read(links) = k.links() else { panic!("the links are read") };
        let g = relations::build(k).unwrap();
        (links[0].state, g.edges()[0].multiplicity.parent)
    }

    #[test]
    fn with_foreign_keys_off_a_link_is_declared_only() {
        assert_eq!(state_and_parent(&read(false)), (LinkState::Declared, Card::ZeroOrOne));
    }

    #[test]
    fn with_foreign_keys_on_a_not_null_link_to_a_key_has_one_parent() {
        assert_eq!(state_and_parent(&read(true)), (LinkState::CheckedOnWrite, Card::One));
    }
}
