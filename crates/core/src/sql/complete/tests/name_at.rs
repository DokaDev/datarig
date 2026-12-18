//! What the name at the cursor stands for ([`name_at`]), per engine. The cursor is written `|`
//! in the text (removed before it is read).

use super::*;
use crate::sql::dialect::MySqlMode;

/// The name at the cursor, in Normal mode (`after_word` false: the cursor is on a character).
fn at(d: Dialect, text: &str) -> NameAt {
    at_mode(d, text, false)
}

fn at_mode(d: Dialect, text: &str, after_word: bool) -> NameAt {
    let cursor = text.find('|').expect("a cursor marker");
    let src = text.replacen('|', "", 1);
    name_at(d, &src, LexState::default(), cursor, after_word)
}

fn table(parts: &[&str]) -> NameAt {
    NameAt::Table(parts.iter().map(|p| p.to_string()).collect())
}

fn with(name: &str) -> NameAt {
    NameAt::WithQuery(name.to_string())
}

fn ambiguous(text: &str) -> NameAt {
    NameAt::Ambiguous(text.to_string())
}

const NOTHING: NameAt = NameAt::Nothing;

fn check(d: Dialect, cases: &[(&str, NameAt)]) {
    for (text, want) in cases {
        assert_eq!(&at(d, text), want, "{d:?}: {text}");
    }
}

fn mysql(ansi_quotes: bool) -> Dialect {
    Dialect::MySql(MySqlMode { ansi_quotes, ..MySqlMode::default() })
}

#[test]
fn postgres_table_names() {
    check(
        Dialect::Postgres,
        &[
            ("select * from Ord|ers", table(&["orders"])),
            ("select * from \"Or|ders\"", table(&["Orders"])),
            ("select * from public.ord|ers", table(&["public", "orders"])),
            ("select * from pub|lic.orders", table(&["public", "orders"])),
            ("select * from db.public.or|ders", table(&["db", "public", "orders"])),
            ("select * from |db.public.orders", table(&["db", "public", "orders"])),
            ("select * from only ord|ers", table(&["orders"])),
            ("select * from a join |b on true", table(&["b"])),
            ("select * from a, |b", table(&["b"])),
            ("table ord|ers", table(&["orders"])),
            ("update ord|ers set status = 'x'", table(&["orders"])),
            ("insert into ord|ers (a) values (1)", table(&["orders"])),
            ("truncate table ord|ers", table(&["orders"])),
            ("alter table only ord|ers add column x int", table(&["orders"])),
            ("drop table if exists ord|ers", table(&["orders"])),
            ("delete from t using |u", table(&["u"])),
            ("delete from |t using u", table(&["t"])),
            ("create table o|rd (customer_id int references customers(id))", table(&["ord"])),
            ("create table ord (customer_id int references custo|mers(id))", table(&["customers"])),
            ("merge into ord|ers o using src s on o.id = s.id", table(&["orders"])),
            ("merge into orders o using s|rc s on o.id = s.id", table(&["src"])),
        ],
    );
}

/// In Insert mode the cursor sits after the word just typed: the name ending at it counts. In
/// Normal mode the cursor is on a character, and a blank or a dot after a name is nothing.
#[test]
fn postgres_insert_mode_reads_the_word_before_the_cursor() {
    for (text, want) in [
        ("select * from orders|", table(&["orders"])),
        ("select * from shop.orders|", table(&["shop", "orders"])),
        ("select o.id| from shop.orders o", table(&["shop", "orders"])),
        ("select o|. from shop.orders o", table(&["shop", "orders"])),
        ("select * from orders|,b", table(&["orders"])),
        ("delete from t using u|", table(&["u"])),
        ("select * from orders |", NOTHING),
    ] {
        assert_eq!(at_mode(Dialect::Postgres, text, true), want, "insert: {text}");
    }
    for text in
        ["select * from orders| where true", "select * from orders|", "select * from orders|,b", "select o|. from t o"]
    {
        assert_eq!(at(Dialect::Postgres, text), NOTHING, "normal: {text}");
    }
}

#[test]
fn postgres_aliases_and_qualified_columns() {
    check(
        Dialect::Postgres,
        &[
            ("select o.id from orders |o where true", table(&["orders"])),
            ("select o.id from orders as |o", table(&["orders"])),
            ("select o.id from db.shop.orders |o", table(&["db", "shop", "orders"])),
            ("select |o.id from orders o", table(&["orders"])),
            ("select o.i|d from shop.orders o", table(&["shop", "orders"])),
            ("select O.id from shop.orders |o", table(&["shop", "orders"])),
            ("select orders.i|d from shop.orders", table(&["shop", "orders"])),
            ("select shop.orders.i|d from shop.orders", table(&["shop", "orders"])),
            ("select s|hop.orders.id from shop.orders", table(&["shop", "orders"])),
            ("select ord|ers.id from shop.orders", table(&["shop", "orders"])),
            ("select |o. from shop.orders o", table(&["shop", "orders"])),
            ("select o|. from shop.orders o", NOTHING),
            ("select o.| from shop.orders o", NOTHING),
            // An alias hides the table's name as a qualifier.
            ("select |o.id from orders o join o2 on true", table(&["orders"])),
            // A derived table's alias stands for no table.
            ("select * from (select 1 x) s where |s.x = 1", NOTHING),
            ("select * from (select 1 x) |s", NOTHING),
            // A bare column is not guessed, even with one table.
            ("select na|me from orders", NOTHING),
            ("update orders set sta|tus = 'x'", NOTHING),
            ("insert into orders (|a) values (1)", NOTHING),
            // A bare name equal to a table's name is not that table.
            ("select ord|ers from orders", NOTHING),
            // An unknown qualifier.
            ("select |z.id from orders o", NOTHING),
            ("select * from a join b using (i|d)", NOTHING),
        ],
    );
}

#[test]
fn postgres_an_alias_of_several_tables_is_ambiguous() {
    let q = "select o.i|d from orders o where exists (select 1 from payments o where o.x = 1)";
    assert_eq!(at(Dialect::Postgres, q), ambiguous("o"));
    // The same table under one alias twice is one table.
    let same = "select o.i|d from orders o where exists (select 1 from orders o where o.x = 1)";
    assert_eq!(at(Dialect::Postgres, same), table(&["orders"]));
    // Where it is declared, an alias is its own table.
    let decl = "select o.id from orders |o where exists (select 1 from payments o)";
    assert_eq!(at(Dialect::Postgres, decl), table(&["orders"]));
    // A table name used as a qualifier, read twice under different schemas.
    let two = "select orders.i|d from shop.orders, (select 1 from public.orders) x";
    assert_eq!(at(Dialect::Postgres, two), ambiguous("orders"));
}

#[test]
fn postgres_with_queries() {
    check(
        Dialect::Postgres,
        &[
            ("with rec|ent as (select 1) select * from recent", with("recent")),
            ("with recent(a) as (select 1) select * from rec|ent", with("recent")),
            ("with recursive rec|ent(a) as (select 1) select * from recent", with("recent")),
            ("with a as (select 1), |b as (select 2) select * from b", with("b")),
            ("with Recent as (select 1) select r.|x from recent r", with("recent")),
            ("with recent as (select 1) select * from recent |r", with("recent")),
            // A WITH query hides a table of the same name ...
            ("with orders as (select 1) select * from ord|ers", with("orders")),
            // ... but not a qualified one.
            ("with orders as (select 1) select * from shop.ord|ers", table(&["shop", "orders"])),
            // A use of its name as a bare word elsewhere is nothing.
            ("with recent as (select 1) select rec|ent from t", NOTHING),
        ],
    );
}

#[test]
fn postgres_functions_literals_and_keywords_are_nothing() {
    check(
        Dialect::Postgres,
        &[
            ("select * from generate_se|ries(1, 3) g", NOTHING),
            ("select * from generate_series(1, 3) |g", NOTHING),
            ("select |g.x from generate_series(1, 3) g", NOTHING),
            ("select * from shop.f|n(1) f", NOTHING),
            ("select * from a join lateral f|n(a.x) f on true", NOTHING),
            ("select * from a, f|n(1)", NOTHING),
            ("select n|ow()", NOTHING),
            ("select * from orders -- ord|ers", NOTHING),
            ("select * from orders /* ord|ers */", NOTHING),
            ("select 'ord|ers' from orders", NOTHING),
            ("sel|ect * from orders", NOTHING),
            ("select * fr|om orders", NOTHING),
            ("select * from orders where id = 1|2", NOTHING),
            ("select * from orders where id |= 1", NOTHING),
            ("|", NOTHING),
            ("  |  ", NOTHING),
            ("do $$ begin delete from ord|ers; end $$", NOTHING),
            ("do $f$ begin delete from ord|ers; end $f$", NOTHING),
        ],
    );
}

#[test]
fn mysql_and_mariadb_names() {
    let maria = Dialect::MariaDb(MySqlMode::default());
    for d in [mysql(false), maria] {
        check(
            d,
            &[
                ("select * from `Ord|ers`", table(&["Orders"])),
                ("select * from Ord|ers", table(&["Orders"])),
                ("select * from shop.Ord|ers", table(&["shop", "Orders"])),
                ("select * from `sh|op`.`orders`", table(&["shop", "orders"])),
                ("select * from \"ord|ers\"", NOTHING),
                ("select * from orders straight_join cust|omers", table(&["customers"])),
                ("select c.i|d from orders straight_join customers c", table(&["customers"])),
                ("delete |o from orders o join customers c on c.id = o.customer_id", table(&["orders"])),
                ("delete o from orders o join customers c on c.id = |o.customer_id", table(&["orders"])),
                ("lock tables ord|ers write", table(&["orders"])),
                ("select * from orders o use index (i) where |o.id = 1", table(&["orders"])),
            ],
        );
    }
    let ansi = mysql(true);
    check(
        ansi,
        &[
            ("select * from \"ord|ers\"", table(&["orders"])),
            ("select * from \"Shop\".\"Ord|ers\"", table(&["Shop", "Orders"])),
        ],
    );
    check(
        Dialect::MariaDb(MySqlMode { ansi_quotes: true, ..MySqlMode::default() }),
        &[("select * from \"ord|ers\"", table(&["orders"]))],
    );
}

#[test]
fn sqlite_names() {
    check(
        Dialect::Sqlite,
        &[
            ("select * from \"Or|ders\"", table(&["Orders"])),
            ("select * from `or|ders`", table(&["orders"])),
            ("select * from [or|ders]", table(&["orders"])),
            ("select * from Ord|ers", table(&["Orders"])),
            ("select * from main.ord|ers", table(&["main", "orders"])),
            ("select * from temp.|t", table(&["temp", "t"])),
            ("select o.|x from main.orders o", table(&["main", "orders"])),
            ("select * from orders where x = 'ord|ers'", NOTHING),
        ],
    );
}

/// SQL Server: `#tmp` is lexed as one name, so a temporary table is a table of one part named
/// with its `#`.
#[test]
fn sql_server_names() {
    check(
        Dialect::Mssql,
        &[
            ("select * from [dbo].[ord|ers]", table(&["dbo", "orders"])),
            ("select * from [d|bo].[orders]", table(&["dbo", "orders"])),
            ("select * from \"ord|ers\"", table(&["orders"])),
            ("select * from db.dbo.ord|ers", table(&["db", "dbo", "orders"])),
            ("select * from srv.db.dbo.ord|ers", table(&["srv", "db", "dbo", "orders"])),
            ("select * from s|rv.db.dbo.orders", table(&["srv", "db", "dbo", "orders"])),
            ("select * from #tm|p", table(&["#tmp"])),
            ("select * from ##glo|bal", table(&["##global"])),
            ("select o.i|d from orders o with (nolock)", table(&["orders"])),
            ("select * from orders |o with (nolock)", table(&["orders"])),
            ("select * from orders o wi|th (nolock)", NOTHING),
            ("select * from orders o with (nol|ock)", NOTHING),
            ("merge into tar|get t using source s on t.id = s.id", table(&["target"])),
            ("merge into target t using sou|rce s on t.id = s.id", table(&["source"])),
            ("merge target t using source s on t.id = |s.id", table(&["source"])),
            ("merge into target using sou|rce on target.id = source.id", table(&["source"])),
            ("merge into target using source on targ|et.id = source.id", table(&["target"])),
            ("update |o set x = 1 from orders o", table(&["orders"])),
            ("select * from dbo.f|n(1) f", NOTHING),
        ],
    );
}

/// Completion reads a name of three or four parts by its last two (schema and table).
#[test]
fn completion_reads_the_last_two_parts_of_a_long_name() {
    assert_eq!(labels(&run("SELECT o.| FROM db.shop.orders o")), vec!["id", "user_id", "status", "total_amount"]);
    assert_eq!(labels(&run("SELECT o.| FROM srv.db.shop.orders o")), vec!["id", "user_id", "status", "total_amount"]);
    // A function in the FROM list is no table: its alias qualifies nothing.
    assert!(run("SELECT g.| FROM generate_series(1, 3) g").is_empty());
}

/// Only the statement around the cursor is read: its aliases and WITH queries, not those of the
/// statements before or after it in the text.
#[test]
fn only_the_statement_around_the_cursor_counts() {
    check(
        Dialect::Postgres,
        &[
            ("select * from orders o; select |o.id from payments o", table(&["payments"])),
            ("select * from orders o; select |o.id from payments p", NOTHING),
            ("select |o.id from payments p; select * from orders o", NOTHING),
            ("with orders as (select 1) select * from orders; select * from ord|ers", table(&["orders"])),
            ("select * from orders;| select 1", NOTHING),
        ],
    );
    assert_eq!(at_mode(Dialect::Postgres, "select * from orders|; select 1", true), table(&["orders"]));
    check(mysql(false), &[("select * from orders o; select |o.id from payments o", table(&["payments"]))]);
    // SQL Server: a `GO` line ends a batch, with no `;`.
    check(
        Dialect::Mssql,
        &[
            ("select * from orders o\nGO\nselect |o.id from payments o", table(&["payments"])),
            ("select * from orders o\ngo\nselect |o.id from payments p", NOTHING),
            ("select |o.id from orders o\nGO\nselect * from payments o", table(&["orders"])),
            ("select * from orders o\n|GO\nselect * from payments o", NOTHING),
        ],
    );
}

/// MySQL's `ON DUPLICATE KEY UPDATE` names columns; PostgreSQL's `FOR UPDATE OF` names tables.
#[test]
fn update_after_duplicate_key_names_no_table() {
    for d in [mysql(false), Dialect::MariaDb(MySqlMode::default())] {
        check(
            d,
            &[
                ("insert into t (a) values (1) on duplicate key update |a = 1", NOTHING),
                ("insert into t (a) values (1) on duplicate key update a = 1, |b = 2", NOTHING),
                ("insert into |t (a) values (1) on duplicate key update a = 1", table(&["t"])),
            ],
        );
    }
    check(
        Dialect::Postgres,
        &[
            ("select * from orders for update of |orders", table(&["orders"])),
            ("select * from shop.orders o for update of |o", table(&["shop", "orders"])),
        ],
    );
}

/// SQL Server's old table hints written without `WITH` (`orders (NOLOCK)`) are no call.
#[test]
fn sql_server_hints_in_parentheses_are_no_call() {
    check(
        Dialect::Mssql,
        &[
            ("select * from ord|ers (nolock)", table(&["orders"])),
            ("select * from ord|ers (NOLOCK, READPAST)", table(&["orders"])),
            ("select * from ord|ers (index(ix_a), updlock)", table(&["orders"])),
            ("select * from ord|ers (index = ix_a, nolock)", table(&["orders"])),
            ("select * from orders (nolock) where |orders.id = 1", table(&["orders"])),
            ("select * from orders (nolock) join |customers c on c.id = 1", table(&["customers"])),
            ("select * from orders (nol|ock)", NOTHING),
            ("select * from dbo.f|n(1)", NOTHING),
            ("select * from f|n(nolock, x)", NOTHING),
        ],
    );
    // Elsewhere a name followed by `(` in a FROM list is a function.
    check(Dialect::Postgres, &[("select * from ord|ers (nolock)", NOTHING)]);
}

/// A name of one part where a table goes that is also another table's alias stands for that
/// table only as the target of UPDATE or DELETE (`UPDATE o SET … FROM orders o`).
#[test]
fn a_target_named_by_an_alias() {
    check(
        Dialect::Mssql,
        &[
            ("update |o set x = 1 from orders o", table(&["orders"])),
            ("delete from |o from orders o", table(&["orders"])),
            ("select * from orders o join |o x on 1 = 1", table(&["o"])),
            ("insert into |o select * from orders o", table(&["o"])),
        ],
    );
    check(
        Dialect::Postgres,
        &[
            ("select * from orders o join |o x on true", table(&["o"])),
            ("insert into |o select * from orders o", table(&["o"])),
        ],
    );
}

/// Completion reads the tables written after USING, TABLE, REFERENCES and MERGE, and names of
/// three or four parts by their last two.
#[test]
fn completion_reads_the_new_table_positions() {
    let users = vec!["id", "email", "name", "nickname"];
    assert_eq!(labels(&run("DELETE FROM shop.orders o USING shop.users u WHERE u.|")), users);
    assert_eq!(labels(&run("MERGE INTO shop.orders o USING shop.users u ON u.|")), users);
    assert_eq!(labels(&run("SELECT u.| FROM db.shop.users u")), users);
    assert_eq!(labels(&run("SELECT u.| FROM srv.db.shop.users u")), users);
    assert_eq!(run("ALTER TABLE shop.users RENAME COLUMN em|")[0], ("email".to_string(), Kind::Column));
    assert_eq!(run("CREATE TABLE t (u bigint REFERENCES shop.users (em|")[0], ("email".to_string(), Kind::Column));
    let mssql = |src: &str| {
        let cursor = src.find('|').expect("a cursor marker");
        complete_in_dialect(&src.replace('|', ""), cursor, &cat(), false, &[], Dialect::Mssql)
            .map(|c| c.items.into_iter().map(|i| i.label).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    // SQL Server writes names in brackets.
    let bracketed = vec!["[id]", "[email]", "[name]", "[nickname]"];
    assert_eq!(mssql("MERGE shop.orders o USING shop.users u ON u.|"), bracketed);
    assert_eq!(mssql("SELECT u.| FROM srv.db.shop.users u WITH (NOLOCK)"), bracketed);
    assert_eq!(mssql("SELECT u.| FROM shop.users (NOLOCK) JOIN shop.orders u ON 1 = 1").len(), 4);
}

#[test]
fn a_table_written_in_a_from_list_is_that_table_whatever_aliases_say() {
    check(
        Dialect::Postgres,
        &[
            ("SELECT * FROM |orders WHERE EXISTS (SELECT 1 FROM customers orders)", table(&["orders"])),
            ("SELECT * FROM orders WHERE EXISTS (SELECT 1 FROM |customers orders)", table(&["customers"])),
        ],
    );
}

#[test]
fn postgres_quoted_names_that_differ_in_case_are_two_names() {
    check(
        Dialect::Postgres,
        &[
            (r#"SELECT |"a".id FROM orders "a" JOIN customers "A" ON true"#, table(&["orders"])),
            (r#"SELECT |"A".id FROM orders "a" JOIN customers "A" ON true"#, table(&["customers"])),
            // A bare name is folded, so it is the lower-case quoted one.
            (r#"SELECT |A.id FROM orders "a" JOIN customers "A" ON true"#, table(&["orders"])),
            (r#"WITH "R" AS (SELECT 1) SELECT * FROM |r"#, table(&["r"])),
            (r#"WITH "R" AS (SELECT 1) SELECT * FROM |"R""#, with("R")),
        ],
    );
    // Elsewhere names that differ only in case still stand for one another.
    check(Dialect::Sqlite, &[(r#"SELECT |"a".id FROM orders "a" JOIN customers "A" ON 1"#, ambiguous(r#""a""#))]);
}

#[test]
fn each_statement_reads_its_own_aliases() {
    let text = "select o.id from orders o; select o.id from customers o;";
    let first = text.replacen("o.id", "|o.id", 1);
    let second = "select o.id from orders o; select |o.id from customers o;";
    check(Dialect::Postgres, &[(first.as_str(), table(&["orders"])), (second, table(&["customers"]))]);
}
