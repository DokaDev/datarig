//! What the name at the cursor stands for ([`name_at`]), per engine. The cursor is written `|`
//! in the text (removed before it is read).

use super::*;
use crate::sql::dialect::MySqlMode;

fn at(d: Dialect, text: &str) -> NameAt {
    let cursor = text.find('|').expect("a cursor marker");
    let src = text.replacen('|', "", 1);
    name_at(d, &src, LexState::default(), cursor)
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
            ("select * from a join b| on true", table(&["b"])),
            ("select * from a, |b", table(&["b"])),
            ("table ord|ers", table(&["orders"])),
            ("update ord|ers set status = 'x'", table(&["orders"])),
            ("insert into ord|ers (a) values (1)", table(&["orders"])),
            ("truncate table ord|ers", table(&["orders"])),
            ("alter table only ord|ers add column x int", table(&["orders"])),
            ("drop table if exists ord|ers", table(&["orders"])),
            ("delete from t using u|", table(&["u"])),
            ("delete from t| using u", table(&["t"])),
            ("create table o|rd (customer_id int references customers(id))", table(&["ord"])),
            ("create table ord (customer_id int references custo|mers(id))", table(&["customers"])),
            ("merge into ord|ers o using src s on o.id = s.id", table(&["orders"])),
            ("merge into orders o using s|rc s on o.id = s.id", table(&["src"])),
        ],
    );
}

#[test]
fn postgres_insert_mode_reads_the_word_before_the_cursor() {
    check(
        Dialect::Postgres,
        &[
            ("select * from orders|", table(&["orders"])),
            ("select * from shop.orders|", table(&["shop", "orders"])),
            ("select o.id| from shop.orders o", table(&["shop", "orders"])),
            ("select * from orders |", NOTHING),
            ("select * from orders|,b", table(&["orders"])),
        ],
    );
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
            // A qualifier being typed (`o.`): the cursor on its name, not after the dot.
            ("select o|. from shop.orders o", table(&["shop", "orders"])),
            ("select o.| from shop.orders o", NOTHING),
            // An alias hides the table's name as a qualifier.
            ("select o|.id from orders o join o2 on true", table(&["orders"])),
            // A derived table's alias stands for no table.
            ("select * from (select 1 x) s where s|.x = 1", NOTHING),
            ("select * from (select 1 x) |s", NOTHING),
            // A bare column is not guessed, even with one table.
            ("select na|me from orders", NOTHING),
            ("update orders set sta|tus = 'x'", NOTHING),
            ("insert into orders (|a) values (1)", NOTHING),
            // A bare name equal to a table's name is not that table.
            ("select ord|ers from orders", NOTHING),
            // An unknown qualifier.
            ("select z|.id from orders o", NOTHING),
            ("select * from a join b using (i|d)", NOTHING),
        ],
    );
}

#[test]
fn postgres_an_alias_of_several_tables_is_ambiguous() {
    let q = "select o.id| from orders o where exists (select 1 from payments o where o.x = 1)";
    assert_eq!(at(Dialect::Postgres, q), ambiguous("o"));
    // The same table under one alias twice is one table.
    let same = "select o.id| from orders o where exists (select 1 from orders o where o.x = 1)";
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
            ("with Recent as (select 1) select r.x| from recent r", with("recent")),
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
            ("select g|.x from generate_series(1, 3) g", NOTHING),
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
                ("select c.id| from orders straight_join customers c", table(&["customers"])),
                ("delete |o from orders o join customers c on c.id = o.customer_id", table(&["orders"])),
                ("delete o from orders o join customers c on c.id = |o.customer_id", table(&["orders"])),
                ("lock tables ord|ers write", table(&["orders"])),
                ("select * from orders o use index (i) where o|.id = 1", table(&["orders"])),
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
            ("select o.x| from main.orders o", table(&["main", "orders"])),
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
