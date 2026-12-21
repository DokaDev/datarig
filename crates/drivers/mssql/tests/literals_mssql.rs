//! Values copied or exported as SQL from a real SQL Server (2022 and 2025 in CI's
//! `integration (SQL Server)` jobs), written by the app's writers from the result as the driver
//! read it (`sql_cells`, `SqlCells::literal`, the `INSERT`, `UPDATE` and `IN` writers), then run
//! back on the server under other languages and date formats: each must restore as the value it
//! was, or be refused.
//!
//! * A `datetime` or `smalldatetime` written with a space is read by the session's `DATEFORMAT`,
//!   which its language sets: under `SET LANGUAGE British` `2026-01-02 10:00:00.000` is 1 February,
//!   and the 13th is no date at all. Written with a `T` it reads alike under every setting, as
//!   `datetime2`, `datetimeoffset`, `date` and `time` do either way. Every tick of a `datetime`
//!   second (1/300 s) restores to itself.
//! * A `date` copied into a column of another type, as when rows move between tables, is read
//!   by the target's type: a `datetime` or `smalldatetime` reads `N'2026-01-02'` by the
//!   `DATEFORMAT` too (1 February under British). Written as a typed literal,
//!   `CAST(N'2026-01-02' AS date)`, it is the same day under every setting, and the same text in
//!   a `varchar`. A `time` has no day and month to swap: as text it reads alike everywhere.
//! * A `sql_variant` is shown as the value it holds and would be written as text (`N'5'`), which
//!   the column stores as `nvarchar`: each of its values is refused, NULL is not.
//! * A CLR type (`geometry`, `geography`, `hierarchyid`) is read as the bytes the server
//!   serialises it to, the same as `CAST(… AS varbinary(max))`, and written as `0x…` it restores
//!   as the same value.
//!
//! `DATARIG_TEST_MSSQL_URL` as for `integration_mssql.rs`; unset, each test prints `SKIPPED` (with
//! `DATARIG_REQUIRE_MSSQL=1` it fails instead). Only temporary tables (`#zz_…`) are made, and they
//! end with their session.

use datarig_core::driver::{
    Cell, ColumnMeta, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, ReadIn, Session, SessionRole,
    TxRule, ValueKind,
};
use datarig_core::engine::Fact;
use datarig_core::export::{
    Column, Format, Kind, Refused, Row, SqlColumn, Target, UpdateTarget, Writer, sql_cells, sql_in,
};
use datarig_core::profile::ConnectionConfig;
use datarig_core::sql::dialect::Dialect;
use datarig_driver_mssql::MssqlDriver;
use std::borrow::Cow;
use std::io::Write as _;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const D: Dialect = Dialect::Mssql;

fn url(test: &str) -> Option<String> {
    match std::env::var("DATARIG_TEST_MSSQL_URL").ok().filter(|v| !v.is_empty()) {
        Some(url) => Some(url),
        None => {
            if std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_MSSQL_URL must be set when DATARIG_REQUIRE_MSSQL=1");
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: see integration_mssql.rs for the server to start");
            None
        }
    }
}

/// A session of the test server's, and the id of its next statement.
struct Server {
    session: Session,
    rx: UnboundedReceiver<DbEvent>,
    next: u64,
}

impl Server {
    async fn open(url: &str) -> Self {
        let (events, mut rx) = unbounded_channel();
        let profile = ConnectionConfig {
            name: "zz_mssql".into(),
            driver: "sqlserver".into(),
            dsn: Some(url.to_string()),
            sslmode: "require".into(),
            ..ConnectionConfig::default()
        };
        // Every row of a result in one page: the 300 ticks too.
        let opts = ConnectOptions::new(1000, SessionRole::Query, "zz-literals");
        let session = MssqlDriver.connect(&profile, SessionRole::Query, opts, events);
        loop {
            match next(&mut rx).await {
                DbEvent::Connected => return Self { session, rx, next: 0 },
                DbEvent::ConnectFailed { error, .. } => panic!("the session opens: {error:?}"),
                _ => {}
            }
        }
    }

    /// Runs `sql` (one batch): its columns and rows, or the server's error as text.
    async fn try_run(&mut self, sql: &str) -> Result<(Vec<ColumnMeta>, Vec<Vec<Cell>>), String> {
        self.next += 1;
        let id = self.next;
        self.session.send(DbCommand::Execute {
            id,
            statements: vec![sql.to_string()],
            paging: PagingMode::NoHold,
            tx: TxRule::Auto,
            max_rows: None,
        });
        let mut columns = None;
        let mut rows = Vec::new();
        loop {
            match next(&mut self.rx).await {
                DbEvent::Done { id: i, .. } if i == id => return Ok((columns.unwrap_or_default(), rows)),
                DbEvent::Page { id: i, columns: c, rows: r, more, .. } if i == id => {
                    columns = c.or(columns);
                    rows.extend(r);
                    if !more {
                        return Ok((columns.unwrap_or_default(), rows));
                    }
                }
                DbEvent::Failed { id: i, error, .. } if i == id => {
                    return Err(match error {
                        DbError::Server(m) => m.text.clone(),
                        other => format!("{other:?}"),
                    });
                }
                _ => {}
            }
        }
    }

    /// Runs `sql`, which must succeed: its columns and rows.
    async fn run(&mut self, sql: &str) -> (Vec<ColumnMeta>, Vec<Vec<Cell>>) {
        self.try_run(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    /// The rows of `sql`, each as its values joined with ` | ` (NULL as `NULL`).
    async fn lines(&mut self, sql: &str) -> Vec<String> {
        let (_, rows) = self.run(sql).await;
        rows.iter().map(|r| r.iter().map(|v| v.as_deref().unwrap_or("NULL")).collect::<Vec<_>>().join(" | ")).collect()
    }
}

async fn next(rx: &mut UnboundedReceiver<DbEvent>) -> DbEvent {
    tokio::time::timeout(Duration::from_secs(30), rx.recv()).await.expect("an event in time").expect("an event")
}

/// Column `m` as a copy as SQL judges it.
fn sql_column(m: &ColumnMeta) -> SqlColumn<'_> {
    SqlColumn {
        name: &m.name,
        type_name: &m.type_name,
        kind: m.kind,
        auto_increment: false,
        ascii_whole_only: m.ascii_whole_only,
        undecodable: m.undecodable,
        may_be_cut: m.may_be_cut,
    }
}

/// The rows as a copy as SQL takes their values (`sql_cells`, then each value as
/// `SqlCells::literal` writes it into the text), or the first value it refuses.
fn taken<'a>(columns: &[ColumnMeta], rows: &'a [Vec<Cell>]) -> Result<Vec<Vec<Option<Cow<'a, str>>>>, Refused> {
    let sql: Vec<SqlColumn> = columns.iter().map(sql_column).collect();
    let cells = sql_cells(D, &sql, &ReadIn::Unknown, None)?;
    rows.iter()
        .map(|r| {
            r.iter()
                .enumerate()
                .map(|(i, v)| v.as_deref().map(|v| cells.literal(i, v, &Fact::Known(()))).transpose())
                .collect()
        })
        .collect()
}

fn kinds(columns: &[ColumnMeta]) -> Vec<Column<'_>> {
    columns.iter().map(|m| Column { name: &m.name, kind: Kind::of_column(m) }).collect()
}

fn as_rows<'a>(rows: &'a [Vec<Option<Cow<'_, str>>>]) -> Vec<Row<'a>> {
    rows.iter().map(|r| r.iter().map(|v| v.as_deref()).collect()).collect()
}

/// Copy as SQL `INSERT` of `rows` into `table` (of the same columns), one statement a line.
fn inserts(table: &str, columns: &[ColumnMeta], rows: &[Vec<Option<Cow<'_, str>>>]) -> Vec<String> {
    let names = columns.iter().map(|m| m.name.as_str()).collect();
    let target = Target::Table { schema: "dbo", name: table, columns: names, overriding: false };
    let cols = kinds(columns);
    let mut w = Writer::new(Format::Sql(D, target), &cols);
    w.rows(&as_rows(rows));
    w.finish().lines().map(str::to_string).collect()
}

/// Copy as SQL `UPDATE` of `rows` in `table` (of the same columns), found by the first column.
fn updates(table: &str, columns: &[ColumnMeta], rows: &[Vec<Option<Cow<'_, str>>>]) -> Vec<String> {
    let set = columns.iter().enumerate().skip(1).map(|(i, m)| (i, m.name.as_str())).collect();
    let target = UpdateTarget { schema: "dbo", name: table, set, keys: vec![(0, columns[0].name.as_str())] };
    let cols = kinds(columns);
    let mut w = Writer::new(Format::Update(D, target), &cols);
    w.rows(&as_rows(rows));
    w.finish().lines().map(str::to_string).collect()
}

/// `#zz_dates`: every date and time type, each with its value at its edges, the same day and
/// month swapped (2 January), a day no month has (13), and NULL; `#zz_ticks`: every tick of one
/// second of a `datetime` on the 13th. Written with a `T`, which reads alike under every setting.
const DATES: &str = "CREATE TABLE #zz_dates (id int PRIMARY KEY, dt datetime, sdt smalldatetime, \
     dt2 datetime2(7), dto datetimeoffset(7), d date, t time(7)); \
     INSERT INTO #zz_dates VALUES \
     (1, '2026-01-02T10:00:00.000', '2026-01-02T10:00:00', '2026-01-02T10:00:00.1234567', \
         '2026-01-02T10:00:00.1234567+05:30', '2026-01-02', '10:00:00.1234567'), \
     (2, '2026-01-13T23:59:59.997', '2026-01-13T23:59:00', '2026-01-13T23:59:59.9999999', \
         '2026-01-13T23:59:59.9999999-08:00', '2026-01-13', '23:59:59.9999999'), \
     (3, '1753-01-01T00:00:00.000', '1900-01-01T00:00:00', '0001-01-01T00:00:00.0000000', \
         '0001-01-01T14:00:00.0000000+14:00', '0001-01-01', '00:00:00'), \
     (4, '9999-12-31T23:59:59.997', '2079-06-06T23:59:00', '9999-12-31T23:59:59.9999999', \
         '9999-12-31T09:59:59.9999999-14:00', '9999-12-31', '23:59:59.9999999'), \
     (5, NULL, NULL, NULL, NULL, NULL, NULL); \
     SELECT * INTO #zz_back FROM #zz_dates WHERE 1 = 0; \
     CREATE TABLE #zz_ticks (id int PRIMARY KEY, dt datetime); \
     INSERT INTO #zz_ticks SELECT n, \
         CAST(CAST(CAST(46033 AS int) AS binary(4)) + CAST(CAST(10800000 + n AS int) AS binary(4)) AS datetime) \
     FROM (SELECT TOP (300) CAST(ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) - 1 AS int) AS n FROM sys.all_objects) AS n; \
     SELECT * INTO #zz_ticks_back FROM #zz_ticks WHERE 1 = 0";

/// Each value of the rows of `table`, as the server writes it (style 121: the language and date
/// format do not change it), by id.
fn shown(table: &str, columns: &str) -> String {
    let each: Vec<String> =
        columns.split(", ").map(|c| format!("ISNULL(CONVERT(varchar(40), {c}, 121), 'NULL')")).collect();
    format!("SELECT id, {} FROM {table} ORDER BY id", each.join(", "))
}

/// The settings each copy is run back under: languages that read a date with a space as day
/// first and as month first, and a date format that reads it as year, day, month.
const SETTINGS: [&str; 3] =
    ["SET LANGUAGE British", "SET LANGUAGE us_english", "SET LANGUAGE us_english; SET DATEFORMAT ydm"];

/// What running `statements` under `setting` into `back` restored, compared with `from`:
/// `restored` when every row is the same, else how many statements failed and how many rows
/// differ, with the first of each.
async fn restored(s: &mut Server, setting: &str, statements: &[String], from: &str, back: &str, cols: &str) -> String {
    s.run(setting).await;
    let mut failed = Vec::new();
    for sql in statements {
        if let Err(e) = s.try_run(sql).await {
            failed.push(format!("{sql} failed: {e}"));
        }
    }
    s.run("SET LANGUAGE us_english; SET DATEFORMAT mdy").await;
    let want = s.lines(&shown(from, cols)).await;
    let got = s.lines(&shown(back, cols)).await;
    let mut differ: Vec<String> =
        want.iter().zip(&got).filter(|(w, g)| w != g).map(|(w, g)| format!("{g} (was {w})")).collect();
    if want.len() != got.len() {
        differ.push(format!("{} rows (was {})", got.len(), want.len()));
    }
    match (failed.first(), differ.first()) {
        (None, None) => "restored".to_string(),
        (f, d) => format!(
            "{} failed{}, {} differ{}",
            failed.len(),
            f.map(|f| format!(" ({f})")).unwrap_or_default(),
            differ.len(),
            d.map(|d| format!(" ({d})")).unwrap_or_default()
        ),
    }
}

/// A `datetime` and a `smalldatetime` copied as SQL (`INSERT`, `UPDATE`, an `IN` list) restore as
/// the same values under British, `us_english` and `DATEFORMAT ydm`, as every other date and time
/// type does; so does every tick of a `datetime` second.
#[tokio::test]
async fn dates_and_times_copied_as_sql_restore_unchanged_under_every_language() {
    let test = "dates_and_times_copied_as_sql_restore_unchanged_under_every_language";
    let Some(url) = url(test) else { return };
    let mut s = Server::open(&url).await;
    s.run(DATES).await;
    let cols = "dt, sdt, dt2, dto, d, t";
    let (columns, rows) = s.run(&format!("SELECT id, {cols} FROM #zz_dates ORDER BY id")).await;
    // A nullable `smalldatetime` comes as the wire's `datetimen`, named `datetime`: by kind.
    let kinds: Vec<ValueKind> = columns.iter().map(|c| c.kind).collect();
    let (date, time, timestamp, zoned) =
        (ValueKind::Date, ValueKind::Time, ValueKind::Timestamp, ValueKind::TimestampTz);
    assert_eq!(kinds, [ValueKind::Integer, timestamp, timestamp, timestamp, zoned, date, time]);
    let values = taken(&columns, &rows).expect("every date and time is copied");
    let mut got = Vec::new();
    for setting in SETTINGS {
        s.run("DELETE FROM #zz_back").await;
        let insert = inserts("#zz_back", &columns, &values);
        let insert = restored(&mut s, setting, &insert, "#zz_dates", "#zz_back", cols).await;
        got.push(format!("{setting}: insert {insert}"));
        // The same rows, each set by `UPDATE` from NULL.
        s.run("DELETE FROM #zz_back; INSERT INTO #zz_back (id) SELECT id FROM #zz_dates").await;
        let update = updates("#zz_back", &columns, &values);
        let update = restored(&mut s, setting, &update, "#zz_dates", "#zz_back", cols).await;
        got.push(format!("{setting}: update {update}"));
        // Each column's values as an `IN` list match every row that holds one.
        for (i, c) in columns.iter().enumerate().skip(1) {
            let one: Vec<Row> = values.iter().map(|r| vec![r[i].as_deref()]).collect();
            let list = sql_in(D, &[Column { name: &c.name, kind: Kind::of_column(c) }], &one).expect("values");
            s.run(setting).await;
            let matched = s.try_run(&format!("SELECT COUNT(*) FROM #zz_dates WHERE {} IN {list}", c.name)).await;
            s.run("SET LANGUAGE us_english; SET DATEFORMAT mdy").await;
            let matched = matched.map(|(_, r)| r[0][0].clone().unwrap_or_default());
            if matched.as_deref() != Ok("4") {
                got.push(format!("{setting}: {} IN {list} matched {matched:?} of 4 rows", c.name));
            }
        }
    }
    let restored_everywhere: Vec<String> =
        SETTINGS.iter().flat_map(|s| [format!("{s}: insert restored"), format!("{s}: update restored")]).collect();
    assert_eq!(got, restored_everywhere);

    // Every tick of a second: 2026-01-13 10:00:00.000, .003, .007, .010, … .997.
    let (columns, rows) = s.run("SELECT id, dt FROM #zz_ticks ORDER BY id").await;
    assert_eq!(rows.len(), 300);
    let shown_ticks: Vec<Option<&str>> = [0, 1, 2, 299].iter().map(|&i| rows[i][1].as_deref()).collect();
    assert_eq!(
        shown_ticks,
        [
            Some("2026-01-13 10:00:00.000"),
            Some("2026-01-13 10:00:00.003"),
            Some("2026-01-13 10:00:00.007"),
            Some("2026-01-13 10:00:00.997")
        ]
    );
    let values = taken(&columns, &rows).expect("every tick is copied");
    let back = inserts("#zz_ticks_back", &columns, &values);
    let ticks = restored(&mut s, SETTINGS[0], &back, "#zz_ticks", "#zz_ticks_back", "dt").await;
    assert_eq!(ticks, "restored", "every tick of a second under British");
}

/// The settings that read a date written as text into a `datetime` with its day and month
/// swapped (`2026-01-02` as 1 February, and the 13th no date): a language that puts the day
/// first, and each date format with the day before the month.
const DAY_FIRST: [&str; 4] = [
    "SET LANGUAGE British",
    "SET LANGUAGE us_english; SET DATEFORMAT dmy",
    "SET LANGUAGE us_english; SET DATEFORMAT ydm",
    "SET LANGUAGE us_english; SET DATEFORMAT dym",
];

/// A `date` and a `time` copied as SQL (`INSERT`, `UPDATE`, an `IN` list) into a table whose
/// columns of the same names are a `datetime`, a `smalldatetime` or a `varchar`, as when rows
/// move between tables: under British and `DATEFORMAT dmy`, `ydm` and `dym` each restores as the
/// same day at midnight or the same time on 1 January 1900, and in the `varchar` as the text
/// shown; an `IN` list matches each value it was copied from in that type.
#[tokio::test]
async fn a_date_and_a_time_copied_into_other_types_restore_alike_under_every_date_format() {
    let test = "a_date_and_a_time_copied_into_other_types_restore_alike_under_every_date_format";
    let Some(url) = url(test) else { return };
    let mut s = Server::open(&url).await;
    // Days with the day and month swapped, the 13th and the 31st (no such month), and the first
    // and last day of a `smalldatetime`.
    s.run(
        "CREATE TABLE #zz_day (id int PRIMARY KEY, d date, t time(0)); \
         INSERT INTO #zz_day VALUES (1, '2026-01-02', '10:30:00'), (2, '2026-01-13', '23:59:00'), \
             (3, '2026-12-31', '00:00:00'), (4, '1900-01-01', '12:00:00'), (5, '2079-06-06', '00:01:00'), \
             (6, NULL, NULL); \
         CREATE TABLE #zz_day_datetime (id int PRIMARY KEY, d datetime, t datetime); \
         CREATE TABLE #zz_day_smalldatetime (id int PRIMARY KEY, d smalldatetime, t smalldatetime); \
         CREATE TABLE #zz_day_varchar (id int PRIMARY KEY, d varchar(30), t varchar(30))",
    )
    .await;
    let (columns, rows) = s.run("SELECT id, d, t FROM #zz_day ORDER BY id").await;
    let kinds: Vec<ValueKind> = columns.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, [ValueKind::Integer, ValueKind::Date, ValueKind::Time]);
    // The text the copy shows is the server's own (style 121), which the `varchar` must get.
    let read: Vec<String> =
        rows.iter().map(|r| r.iter().map(|v| v.as_deref().unwrap_or("NULL")).collect::<Vec<_>>().join(" | ")).collect();
    assert_eq!(read, s.lines(&shown("#zz_day", "d, t")).await);
    let values = taken(&columns, &rows).expect("a date and a time are copied");
    // Each table copied into, and the values it must hold: the server's own of each type.
    let into = [
        ("#zz_day_datetime", "(SELECT id, CAST(d AS datetime) AS d, CAST(t AS datetime) AS t FROM #zz_day) AS w"),
        (
            "#zz_day_smalldatetime",
            "(SELECT id, CAST(d AS smalldatetime) AS d, CAST(t AS smalldatetime) AS t FROM #zz_day) AS w",
        ),
        (
            "#zz_day_varchar",
            "(SELECT id, CONVERT(varchar(30), d, 121) AS d, CONVERT(varchar(30), t, 121) AS t FROM #zz_day) AS w",
        ),
    ];
    let mut got = Vec::new();
    let mut want = Vec::new();
    for (back, from) in into {
        for setting in DAY_FIRST {
            s.run(&format!("DELETE FROM {back}")).await;
            let insert = inserts(back, &columns, &values);
            let insert = restored(&mut s, setting, &insert, from, back, "d, t").await;
            got.push(format!("{back} {setting}: insert {insert}"));
            // The same rows, each set by `UPDATE` from NULL.
            s.run(&format!("DELETE FROM {back}; INSERT INTO {back} (id) SELECT id FROM #zz_day")).await;
            let update = updates(back, &columns, &values);
            let update = restored(&mut s, setting, &update, from, back, "d, t").await;
            got.push(format!("{back} {setting}: update {update}"));
            want.extend([format!("{back} {setting}: insert restored"), format!("{back} {setting}: update restored")]);
            for (i, c) in columns.iter().enumerate().skip(1) {
                let one: Vec<Row> = values.iter().map(|r| vec![r[i].as_deref()]).collect();
                let list = sql_in(D, &[Column { name: &c.name, kind: Kind::of_column(c) }], &one).expect("values");
                s.run(setting).await;
                let matched = s.try_run(&format!("SELECT COUNT(*) FROM {from} WHERE {} IN {list}", c.name)).await;
                s.run("SET LANGUAGE us_english; SET DATEFORMAT mdy").await;
                let matched = matched.map(|(_, r)| r[0][0].clone().unwrap_or_default());
                if matched.as_deref() != Ok("5") {
                    got.push(format!("{back} {setting}: {} IN {list} matched {matched:?} of 5 rows", c.name));
                }
            }
        }
    }
    assert_eq!(got, want);
}

/// A `sql_variant` is shown as the value it holds (an `int` 5 as `5`, bytes as `0x…`, a `bit` as
/// `true`), which a copy as SQL would write as text: each value is refused, naming the column,
/// and NULL is written. Were one written, the column would hold `nvarchar`, not the type it held.
#[tokio::test]
async fn a_sql_variant_is_refused_and_would_restore_as_text() {
    let test = "a_sql_variant_is_refused_and_would_restore_as_text";
    let Some(url) = url(test) else { return };
    let mut s = Server::open(&url).await;
    // One `INSERT` a row: a `VALUES` list of several rows would give them all its highest type.
    s.run(
        "CREATE TABLE #zz_variant (id int PRIMARY KEY, v sql_variant); \
         INSERT INTO #zz_variant VALUES (1, CAST(5 AS int)); \
         INSERT INTO #zz_variant VALUES (2, CAST(0xABCD AS varbinary(2))); \
         INSERT INTO #zz_variant VALUES (3, CAST(1 AS bit)); \
         INSERT INTO #zz_variant VALUES (4, CAST('2026-01-02T10:00:00' AS datetime)); \
         INSERT INTO #zz_variant VALUES (5, CAST(N'x' AS nvarchar(5))); \
         INSERT INTO #zz_variant VALUES (6, NULL); \
         SELECT * INTO #zz_variant_back FROM #zz_variant WHERE 1 = 0",
    )
    .await;
    let (columns, rows) = s.run("SELECT id, v FROM #zz_variant ORDER BY id").await;
    assert_eq!(columns[1].type_name, "sql_variant");
    let shown: Vec<Option<&str>> = rows.iter().map(|r| r[1].as_deref()).collect();
    assert_eq!(shown, [Some("5"), Some("0xABCD"), Some("true"), Some("2026-01-02 10:00:00.000"), Some("x"), None]);
    let held = s
        .lines("SELECT id, CAST(SQL_VARIANT_PROPERTY(v, 'BaseType') AS varchar(20)) FROM #zz_variant ORDER BY id")
        .await;
    let mut got = Vec::new();
    for (row, held) in rows.iter().zip(&held) {
        let one = std::slice::from_ref(row);
        let line = match taken(&columns, one) {
            Err(r) => format!("{held}: refused {} {:?}", r.column, r.why),
            Ok(values) => {
                let insert = inserts("#zz_variant_back", &columns, &values);
                for sql in &insert {
                    s.run(sql).await;
                }
                let id = row[0].as_deref().unwrap_or_default();
                let back = s
                    .lines(&format!(
                        "SELECT ISNULL(CAST(SQL_VARIANT_PROPERTY(v, 'BaseType') AS varchar(20)), 'NULL') \
                         FROM #zz_variant_back WHERE id = {id}"
                    ))
                    .await;
                format!("{held}: written {}, restored as {}", insert.join(" "), back.join(""))
            }
        };
        got.push(line);
    }
    let refused = |held: &str| format!("{held}: refused v Variant");
    assert_eq!(
        got,
        [
            refused("1 | int"),
            refused("2 | varbinary"),
            refused("3 | bit"),
            refused("4 | datetime"),
            refused("5 | nvarchar"),
            "6 | NULL: written INSERT INTO [dbo].[#zz_variant_back] ([id], [v]) VALUES (6, NULL);, restored as NULL"
                .to_string(),
        ]
    );
}

/// A CLR type is read as the bytes the server serialises it to, the same as `CAST(… AS
/// varbinary(max))` (an empty `hierarchyid`, the root, as `0x`), and copied as SQL as `0x…` it
/// restores as the same value: the same bytes, `STEquals`, the same SRID, `Z` and `M` values and
/// arcs kept.
#[tokio::test]
async fn clr_values_are_read_as_their_bytes_and_restore_unchanged() {
    let test = "clr_values_are_read_as_their_bytes_and_restore_unchanged";
    let Some(url) = url(test) else { return };
    let mut s = Server::open(&url).await;
    s.run(
        "CREATE TABLE #zz_clr (id int PRIMARY KEY, g geometry, gg geography, h hierarchyid); \
         INSERT INTO #zz_clr VALUES (1, geometry::STGeomFromText('POLYGON((0 0, 3 0, 3 3, 0 3, 0 0))', 4326), \
             geography::STGeomFromText('LINESTRING(-122.360 47.656, -122.343 47.656)', 4326), \
             hierarchyid::Parse('/1/2/3/')); \
         INSERT INTO #zz_clr VALUES (2, geometry::STGeomFromText('POINT(1.5 2.25 3 4)', 0), \
             geography::Point(47.651, -122.349, 4269), hierarchyid::GetRoot()); \
         INSERT INTO #zz_clr VALUES (3, geometry::STGeomFromText('CIRCULARSTRING(1 1, 2 0, 1 -1)', 0), \
             geography::STGeomFromText('FULLGLOBE', 4326), hierarchyid::Parse('/1.5/-3/')); \
         INSERT INTO #zz_clr VALUES (4, NULL, NULL, NULL); \
         SELECT * INTO #zz_clr_back FROM #zz_clr WHERE 1 = 0",
    )
    .await;
    let (columns, rows) = s.run("SELECT id, g, gg, h FROM #zz_clr ORDER BY id").await;
    let bytes = |c: &str| format!("ISNULL('0x' + CONVERT(varchar(max), CAST({c} AS varbinary(max)), 2), 'NULL')");
    let server =
        s.lines(&format!("SELECT id, {}, {}, {} FROM #zz_clr ORDER BY id", bytes("g"), bytes("gg"), bytes("h"))).await;
    let read: Vec<String> =
        rows.iter().map(|r| r.iter().map(|v| v.as_deref().unwrap_or("NULL")).collect::<Vec<_>>().join(" | ")).collect();
    assert_eq!(read, server, "the driver reads the bytes the server serialises");
    assert_eq!(rows[1][3].as_deref(), Some("0x"), "the root hierarchyid is empty");
    let values = taken(&columns, &rows).expect("CLR values are copied as their bytes");
    for sql in inserts("#zz_clr_back", &columns, &values) {
        s.run(&sql).await;
    }
    let same = s
        .lines(
            "SELECT a.id, \
             CASE WHEN CAST(a.g AS varbinary(max)) = CAST(b.g AS varbinary(max)) AND a.g.STEquals(b.g) = 1 \
                  AND a.g.STSrid = b.g.STSrid THEN 'same' ELSE 'differs' END, \
             CASE WHEN CAST(a.gg AS varbinary(max)) = CAST(b.gg AS varbinary(max)) AND a.gg.STEquals(b.gg) = 1 \
                  AND a.gg.STSrid = b.gg.STSrid THEN 'same' ELSE 'differs' END, \
             CASE WHEN a.h = b.h THEN 'same' ELSE 'differs' END, \
             b.g.ToString(), b.h.ToString() \
             FROM #zz_clr a JOIN #zz_clr_back b ON b.id = a.id WHERE a.id < 4 ORDER BY a.id",
        )
        .await;
    assert_eq!(
        same,
        [
            "1 | same | same | same | POLYGON ((0 0, 3 0, 3 3, 0 3, 0 0)) | /1/2/3/",
            "2 | same | same | same | POINT (1.5 2.25 3 4) | /",
            "3 | same | same | same | CIRCULARSTRING (1 1, 2 0, 1 -1) | /1.5/-3/",
        ]
    );
    let nulls =
        s.lines("SELECT COUNT(*) FROM #zz_clr_back WHERE id = 4 AND g IS NULL AND gg IS NULL AND h IS NULL").await;
    assert_eq!(nulls, ["1"]);
}

/// How each value of a result is shown in the grid (`ColumnMeta::cell_kind`), as the live server
/// types it: a computed column by its own type, and a `sql_variant` plain whatever it holds.
#[tokio::test]
async fn the_shown_kind_of_a_value_follows_the_servers_type() {
    use datarig_core::driver::CellKind::*;
    let Some(url) = url("the_shown_kind_of_a_value_follows_the_servers_type") else { return };
    let mut s = Server::open(&url).await;
    s.run(
        "CREATE TABLE #zz_kinds (qty int NOT NULL, twice AS qty * 2, late AS DATEADD(day, qty, CAST('2026-01-01' AS date)), \
         rv rowversion); INSERT INTO #zz_kinds (qty) VALUES (1)",
    )
    .await;
    let cases = [
        ("CAST(1 AS tinyint)", Number),
        ("CAST(1 AS bigint)", Number),
        ("CAST(1.5 AS decimal(5, 2))", Number),
        ("CAST(1.5 AS money)", Number),
        ("CAST(1.5 AS smallmoney)", Number),
        ("CAST(1.5 AS float)", Number),
        ("CAST(1.5 AS real)", Number),
        ("CAST(1 AS bit)", Boolean),
        ("CAST('2026-01-01' AS date)", Date),
        ("CAST('10:00' AS time)", Date),
        ("CAST('2026-01-01' AS datetime)", Date),
        ("CAST('2026-01-01' AS smalldatetime)", Date),
        ("CAST('2026-01-01' AS datetime2)", Date),
        ("CAST('2026-01-01' AS datetimeoffset)", Date),
        ("CAST('<a/>' AS xml)", Structured),
        ("NEWID()", Structured),
        ("CAST(1 AS binary(4))", Structured),
        ("CAST(1 AS varbinary(max))", Structured),
        ("geometry::Point(1, 2, 0)", Structured),
        ("CAST('/1/' AS hierarchyid)", Structured),
        ("CAST('x' AS varchar(9))", Plain),
        ("CAST(N'x' AS nvarchar(max))", Plain),
        ("CAST(1 AS sql_variant)", Plain),
        ("CAST(CAST('2026-01-01' AS date) AS sql_variant)", Plain),
        ("qty", Number),
        ("twice", Number),
        ("late", Date),
        ("rv", Structured),
    ];
    let list: Vec<String> = cases.iter().enumerate().map(|(i, (e, _))| format!("{e} AS c{i}")).collect();
    let (columns, rows) = s.run(&format!("SELECT {} FROM #zz_kinds", list.join(", "))).await;
    assert_eq!((columns.len(), rows.len()), (cases.len(), 1));
    for ((column, value), (expr, want)) in columns.iter().zip(&rows[0]).zip(cases) {
        let v = value.as_deref().unwrap_or_else(|| panic!("{expr} is NULL"));
        let class = || panic!("the server types columns, not values");
        assert_eq!(column.cell_kind(v, class), want, "{expr} ({})", column.type_name);
    }
}
