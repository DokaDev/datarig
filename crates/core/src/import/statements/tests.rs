use super::*;
use crate::driver::structure::{ColumnFill, RelationKind, StructureColumn, TableStructure};
use crate::driver::{ColumnMeta, EditFormat, ValueKind};
use crate::edit::{EditSql, TableRef, format};
use crate::import::{Mapping, Row};
use crate::sql::dialect::{Dialect, MySqlMode};

fn engines() -> [(Dialect, EditFormat); 5] {
    let mode = MySqlMode::default();
    [
        (Dialect::Postgres, EditFormat::Postgres),
        (Dialect::MySql(mode), EditFormat::MySql(Default::default())),
        (Dialect::MariaDb(mode), EditFormat::MariaDb),
        (Dialect::Sqlite, EditFormat::Sqlite),
        (Dialect::Mssql, EditFormat::Mssql),
    ]
}

/// Table `app.t` of a number `id`, filled as `fill` says, and a text `v`.
fn target(f: &dyn EditSql, fill: ColumnFill) -> Target {
    let column = |name: &str, ty: &str, fill| StructureColumn {
        name: name.into(),
        type_name: ty.into(),
        not_null: false,
        default: None,
        fill,
        enum_labels: Vec::new(),
        collation: None,
        invisible: false,
        base_type: None,
        money: None,
        unpadded: false,
        inherited_default: None,
        reads: Default::default(),
    };
    let columns = vec![column("id", "bigint", fill), column("v", "text", ColumnFill::Default)];
    let s = TableStructure { columns, ..TableStructure::new(RelationKind::Table) };
    let read = [
        ColumnMeta::new("id".to_string(), "bigint".to_string(), ValueKind::Integer, None),
        ColumnMeta::new("v".to_string(), "text".to_string(), ValueKind::Text, None),
    ];
    Target::new(TableRef { schema: "app".into(), name: "t".into() }, &s, &read, f).unwrap()
}

/// The statements for rows `1..` of the texts, made with `limit` changed by `with`.
fn statements(
    (d, f): (Dialect, EditFormat),
    fill: ColumnFill,
    texts: &[&str],
    with: impl Fn(&mut Statements),
) -> Vec<Statement> {
    let sql = format(f);
    let t = target(&*sql, fill);
    let mut checker = Checker::new(d, &*sql, &t, &Mapping::by_place(2, &t), None).unwrap();
    let mut s = Statements::new(&checker, &t);
    with(&mut s);
    let mut out = Vec::new();
    for (n, text) in (1u64..).zip(texts) {
        let row = Row { number: n, line: n, values: vec![Some(n.to_string()), Some(text.to_string())] };
        out.extend(s.push(checker.line(&row).unwrap()));
    }
    out.extend(s.end());
    assert!(s.end().is_none(), "the last statement comes once");
    out
}

#[test]
fn rows_go_together_in_one_insert() {
    let got: Vec<String> = engines()
        .into_iter()
        .map(|e| {
            let all = statements(e, ColumnFill::Default, &["a", "it's"], |_| ());
            assert_eq!((all.len(), all[0].first, all[0].rows), (1, 1, 2));
            assert_eq!(all[0].stored_as_sent(&[]), Ok(()), "nothing to read back");
            all[0].sql.clone()
        })
        .collect();
    assert_eq!(
        got,
        [
            r#"INSERT INTO "app"."t" ("id", "v") VALUES ('1', 'a'), ('2', 'it''s')"#,
            "INSERT INTO `app`.`t` (`id`, `v`) VALUES (1, 'a'), (2, 'it''s')",
            "INSERT INTO `app`.`t` (`id`, `v`) VALUES (1, 'a'), (2, 'it''s')",
            r#"INSERT OR ABORT INTO "app"."t" ("id", "v") VALUES (1, 'a'), (2, 'it''s')"#,
            "INSERT INTO [app].[t] ([id], [v]) VALUES (1, N'a'), (2, N'it''s')",
        ]
    );
}

#[test]
fn a_file_fills_an_identity_postgres_always_makes() {
    let pg = engines()[0];
    let all = statements(pg, ColumnFill::IdentityAlways, &["a"], |_| ());
    assert_eq!(all[0].sql, r#"INSERT INTO "app"."t" ("id", "v") OVERRIDING SYSTEM VALUE VALUES ('1', 'a')"#);
    let all = statements(pg, ColumnFill::IdentityByDefault, &["a"], |_| ());
    assert_eq!(all[0].sql, r#"INSERT INTO "app"."t" ("id", "v") VALUES ('1', 'a')"#);
}

/// Every row is in one statement, in order, whatever ends a statement.
fn whole(all: &[Statement], rows: u64) {
    let mut next = 1;
    for s in all {
        assert_eq!(s.first, next);
        next += s.rows;
        assert_eq!(s.sql.matches("), (").count() as u64 + 1, s.rows);
        // PostgreSQL's numbers are in quotes.
        let first = [format!("VALUES ({}, ", s.first), format!("VALUES ('{}', ", s.first)];
        assert!(first.iter().any(|f| s.sql.contains(f)), "{:.200}", s.sql);
    }
    assert_eq!(next, rows + 1);
}

#[test]
fn a_statement_has_no_more_rows_than_the_server_takes_well() {
    for (e, most) in engines().into_iter().zip([1000, 1000, 1000, 1000, 100]) {
        for (rows, want) in [(most, vec![most]), (most + 1, vec![most, 1]), (2 * most, vec![most, most])] {
            let all = statements(e, ColumnFill::Default, &vec!["a"; rows as usize], |_| ());
            assert_eq!(all.iter().map(|s| s.rows).collect::<Vec<_>>(), want, "{:?}", e.1);
            whole(&all, rows);
        }
    }
}

#[test]
fn a_statement_ends_before_it_is_too_long() {
    let pg = engines()[0];
    let head = r#"INSERT INTO "app"."t" ("id", "v") VALUES "#.len();
    let row = "('1', 'aaaa')".len();
    for (most, want) in [
        // Exactly two rows, and a byte less.
        (head + 2 * row + 2, vec![2, 2, 1]),
        (head + 2 * row + 1, vec![1, 1, 1, 1, 1]),
        // A row longer than all of it goes alone.
        (1, vec![1, 1, 1, 1, 1]),
    ] {
        let all = statements(pg, ColumnFill::Default, &["aaaa"; 5], |s| s.most_bytes = most);
        assert_eq!(all.iter().map(|s| s.rows).collect::<Vec<_>>(), want, "{most}");
        assert!(most == 1 || all.iter().all(|s| s.sql.len() <= most));
        whole(&all, 5);
    }
    // A server that takes less: each statement is one it takes, as each row was checked to be.
    let sql = format(pg.1);
    let t = target(&*sql, ColumnFill::Default);
    let most = head + 2 * row + 2;
    let mut checker = Checker::new(pg.0, &*sql, &t, &Mapping::by_place(2, &t), Some(most)).unwrap();
    let mut s = Statements::new(&checker, &t);
    let values = |n: u64| vec![Some(n.to_string()), Some("aaaa".to_string())];
    let mut all: Vec<Statement> =
        (1..=5).filter_map(|n| s.push(checker.line(&Row { number: n, line: n, values: values(n) }).unwrap())).collect();
    all.extend(s.end());
    assert!(all.iter().all(|s| s.sql.len() <= most) && all.len() == 3, "{all:?}");
    whole(&all, 5);
    let long = "x".repeat(STATEMENT_BYTES);
    let all = statements(pg, ColumnFill::Default, &["a", &long, "b", "c"], |_| ());
    assert_eq!(all.iter().map(|s| s.rows).collect::<Vec<_>>(), [1, 1, 2]);
    whole(&all, 4);
}
