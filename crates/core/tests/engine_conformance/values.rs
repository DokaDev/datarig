//! Values the user types into a cell (`edit::check_input`) and values a copy as SQL writes
//! (`export::sql_cells`), on each engine.

use crate::Engine::{MariaDb, MySql, Pg, Sqlite, SqliteVersionUnknown};
use crate::{Case, Engine, verdict};
use datarig_core::driver::structure::{ColumnFill, StructureColumn};
use datarig_core::driver::{ReadIn, SessionValues, ValueKind};
use datarig_core::edit::{Exactness, TableColumn, check_input};
use datarig_core::export::{Kind, SqlColumn, sql_cells, sql_value};
use datarig_core::sql::dialect::Dialect;

/// A value typed for a table column of a type.
pub struct Typed {
    pub type_name: &'static str,
    pub kind: ValueKind,
    pub labels: &'static [&'static str],
    pub text: &'static str,
}

/// Whether the typed value is taken on `e`.
pub fn input(e: Engine, t: &Typed) -> String {
    input_in(e.dialect(), t)
}

/// [`input`] in dialect `d`.
pub fn input_in(d: Dialect, t: &Typed) -> String {
    let column = TableColumn {
        column: StructureColumn {
            name: "c".to_string(),
            type_name: t.type_name.to_string(),
            not_null: false,
            default: None,
            fill: ColumnFill::Default,
            enum_labels: t.labels.iter().map(|l| l.to_string()).collect(),
            collation: None,
            invisible: false,
            base_type: None,
            money: None,
            unpadded: false,
            inherited_default: None,
            reads: Default::default(),
        },
        kind: t.kind,
        exact: Exactness::Exact,
        repeated: false,
    };
    verdict(&check_input(d, &column, t.text))
}

fn typed(type_name: &'static str, kind: ValueKind, text: &'static str) -> Typed {
    Typed { type_name, kind, labels: &[], text }
}

pub fn input_cases() -> Vec<Case<Typed>> {
    use ValueKind as V;
    vec![
        Case {
            name: "integer",
            input: typed("int", V::Integer, "12"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "ok")],
        },
        Case {
            name: "integer with a point",
            input: typed("int", V::Integer, "1.5"),
            expect: &[
                (Pg, "NotWholeNumber"),
                (MySql, "NotWholeNumber"),
                (MariaDb, "NotWholeNumber"),
                (Sqlite, "NotWholeNumber"),
                (Engine::SqlServer, "NotWholeNumber"),
            ],
        },
        Case {
            name: "tinyint out of range",
            input: typed("tinyint", V::Integer, "300"),
            expect: &[
                (Pg, "ok"),
                (MySql, "OutOfRange { type_name: \"tinyint\" }"),
                (MariaDb, "OutOfRange { type_name: \"tinyint\" }"),
                (Sqlite, "ok"),
                (Engine::SqlServer, "OutOfRange { type_name: \"tinyint\" }"),
            ],
        },
        Case {
            name: "smallint out of range",
            input: typed("smallint", V::Integer, "40000"),
            expect: &[
                (Pg, "OutOfRange { type_name: \"smallint\" }"),
                (MySql, "OutOfRange { type_name: \"smallint\" }"),
                (MariaDb, "OutOfRange { type_name: \"smallint\" }"),
                (Sqlite, "ok"),
                (Engine::SqlServer, "OutOfRange { type_name: \"smallint\" }"),
            ],
        },
        Case {
            name: "negative unsigned",
            input: typed("int(11) unsigned", V::Integer, "-1"),
            expect: &[
                (Pg, "ok"),
                (MySql, "OutOfRange { type_name: \"int(11) unsigned\" }"),
                (MariaDb, "OutOfRange { type_name: \"int(11) unsigned\" }"),
                (Sqlite, "ok"),
                (Engine::SqlServer, "ok"),
            ],
        },
        Case {
            name: "decimal too many digits",
            input: typed("numeric(5,2)", V::Decimal, "123.456"),
            expect: &[
                (Pg, "TooManyDigits { precision: 5, scale: 2 }"),
                (MySql, "TooManyDigits { precision: 5, scale: 2 }"),
                (MariaDb, "TooManyDigits { precision: 5, scale: 2 }"),
                (Sqlite, "ok"),
                (Engine::SqlServer, "TooManyDigits { precision: 5, scale: 2 }"),
            ],
        },
        Case {
            name: "decimal",
            input: typed("decimal(5,2)", V::Decimal, "123.45"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "ok")],
        },
        Case {
            name: "real",
            input: typed("real", V::Float, "0.1"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "ok")],
        },
        Case {
            name: "float",
            input: typed("float", V::Float, "0.1"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "ok")],
        },
        Case {
            name: "double",
            input: typed("double", V::Float, "0.1"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "ok")],
        },
        Case {
            name: "bool",
            input: typed("boolean", V::Bool, "true"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "ok")],
        },
        Case {
            name: "bool as a number",
            input: typed("boolean", V::Bool, "1"),
            expect: &[
                (Pg, "NotBool"),
                (MySql, "NotBool"),
                (MariaDb, "NotBool"),
                (Sqlite, "NotBool"),
                (Engine::SqlServer, "NotBool"),
            ],
        },
        Case {
            name: "day not in the calendar",
            input: typed("date", V::Date, "2026-02-30"),
            expect: &[
                (Pg, "NotDate"),
                (MySql, "NotDate"),
                (MariaDb, "NotDate"),
                (Sqlite, "NotDate"),
                (Engine::SqlServer, "NotDate"),
            ],
        },
        Case {
            name: "zero date",
            input: typed("date", V::Date, "0000-00-00"),
            expect: &[
                (Pg, "NotDate"),
                (MySql, "ok"),
                (MariaDb, "ok"),
                (Sqlite, "NotDate"),
                (Engine::SqlServer, "NotDate"),
            ],
        },
        Case {
            name: "timestamp",
            input: typed("timestamp", V::Timestamp, "2026-11-18 10:00:00"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "NotTimestamp"), (Engine::SqlServer, "ok")],
        },
        Case {
            name: "timestamp with an offset",
            input: typed("timestamp with time zone", V::TimestampTz, "2026-11-18 10:00:00+00"),
            expect: &[
                (Pg, "ok"),
                (MySql, "NotTimestamp"),
                (MariaDb, "NotTimestamp"),
                (Sqlite, "NotTimestamp"),
                (Engine::SqlServer, "ok"),
            ],
        },
        Case {
            name: "zoned timestamp without an offset",
            input: typed("timestamp", V::TimestampTz, "2026-11-18 10:00:00"),
            expect: &[
                (Pg, "NotTimestamp"),
                (MySql, "ok"),
                (MariaDb, "ok"),
                (Sqlite, "NotTimestamp"),
                (Engine::SqlServer, "NotTimestamp"),
            ],
        },
        Case {
            name: "timestamp too precise",
            input: typed("timestamp(3)", V::Timestamp, "2026-11-18 10:00:00.12345"),
            expect: &[
                (Pg, "TooPrecise { digits: 3 }"),
                (MySql, "TooPrecise { digits: 3 }"),
                (MariaDb, "TooPrecise { digits: 3 }"),
                (Sqlite, "NotTimestamp"),
                (Engine::SqlServer, "TooPrecise { digits: 3 }"),
            ],
        },
        Case {
            name: "time past a day",
            input: typed("time", V::Interval, "838:59:59"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "NotTime"), (Engine::SqlServer, "NotTime")],
        },
        Case {
            name: "time of day",
            input: typed("time", V::Time, "25:00:00"),
            expect: &[
                (Pg, "NotTime"),
                (MySql, "NotTime"),
                (MariaDb, "NotTime"),
                (Sqlite, "NotTime"),
                (Engine::SqlServer, "NotTime"),
            ],
        },
        Case {
            name: "postgres bytes",
            input: typed("bytea", V::Bytes, "\\x0a"),
            expect: &[
                (Pg, "ok"),
                (MySql, "NotBytes { form: ZeroX }"),
                (MariaDb, "NotBytes { form: ZeroX }"),
                (Sqlite, "NotBytes { form: ZeroX }"),
                (Engine::SqlServer, "NotBytes { form: ZeroX }"),
            ],
        },
        Case {
            name: "mysql bytes",
            input: typed("varbinary(4)", V::Bytes, "0x0A"),
            expect: &[
                (Pg, "NotBytes { form: BackslashX }"),
                (MySql, "ok"),
                (MariaDb, "ok"),
                (Sqlite, "ok"),
                (Engine::SqlServer, "ok"),
            ],
        },
        Case {
            name: "bits",
            input: typed("bit(3)", V::Bit, "101"),
            expect: &[
                (Pg, "ok"),
                (MySql, "NotBits { form: BQuoted }"),
                (MariaDb, "NotBits { form: BQuoted }"),
                (Sqlite, "NotBits { form: Digits }"),
                (Engine::SqlServer, "NotBits { form: Digits }"),
            ],
        },
        Case {
            name: "mysql bits",
            input: typed("bit(3)", V::Bit, "b'101'"),
            expect: &[
                (Pg, "NotBits { form: Digits }"),
                (MySql, "ok"),
                (MariaDb, "ok"),
                (Sqlite, "NotBits { form: Digits }"),
                (Engine::SqlServer, "NotBits { form: Digits }"),
            ],
        },
        Case {
            name: "text too long",
            input: typed("varchar(3)", V::Text, "abcd"),
            expect: &[
                (Pg, "TooLong { max: 3 }"),
                (MySql, "TooLong { max: 3 }"),
                (MariaDb, "TooLong { max: 3 }"),
                (Sqlite, "ok"),
                (Engine::SqlServer, "TooLong { max: 3 }"),
            ],
        },
        Case {
            name: "char with trailing spaces",
            input: typed("char(3)", V::Text, "ab "),
            expect: &[
                (Pg, "ok"),
                (MySql, "TrailingSpaces"),
                (MariaDb, "TrailingSpaces"),
                (Sqlite, "ok"),
                // They fill the length, as the server shows such a value.
                (Engine::SqlServer, "ok"),
            ],
        },
        Case {
            name: "char with trailing spaces short of its length",
            input: typed("char(4)", V::Text, "ab "),
            expect: &[
                (Pg, "TrailingSpaces"),
                (MySql, "TrailingSpaces"),
                (MariaDb, "TrailingSpaces"),
                (Sqlite, "ok"),
                (Engine::SqlServer, "TrailingSpaces"),
            ],
        },
        Case {
            name: "text outside ASCII in a type of a code page",
            input: typed("varchar(10)", V::Text, "é한"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "CodePage")],
        },
        Case {
            name: "text outside ASCII in a Unicode type",
            input: typed("nvarchar(10)", V::Text, "é한"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "ok")],
        },
        Case {
            name: "unicode text too long in UTF-16 code units",
            input: typed("nvarchar(2)", V::Text, "\u{1f600}a"),
            expect: &[
                (Pg, "ok"),
                (MySql, "ok"),
                (MariaDb, "ok"),
                (Sqlite, "ok"),
                (Engine::SqlServer, "TooManyUnits { max: 2 }"),
            ],
        },
        Case {
            name: "bytes too long",
            input: typed("varbinary(1)", V::Bytes, "0x0A0B"),
            expect: &[
                (Pg, "NotBytes { form: BackslashX }"),
                (MySql, "BytesTooLong { max: 1 }"),
                (MariaDb, "BytesTooLong { max: 1 }"),
                (Sqlite, "ok"),
                (Engine::SqlServer, "BytesTooLong { max: 1 }"),
            ],
        },
        Case {
            name: "bytes short of a fixed length",
            input: typed("binary(4)", V::Bytes, "0x0A"),
            expect: &[
                (Pg, "NotBytes { form: BackslashX }"),
                (MySql, "Filled { stored: \"0x0A000000\" }"),
                (MariaDb, "Filled { stored: \"0x0A000000\" }"),
                (Sqlite, "ok"),
                (Engine::SqlServer, "Filled { stored: \"0x0A000000\" }"),
            ],
        },
        Case {
            name: "ASCII text in a type of a code page",
            input: typed("char(3)", V::Text, "a~b"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "ok")],
        },
        Case {
            name: "uuid",
            input: typed("uuid", V::Other, "not-a-uuid"),
            expect: &[(Pg, "NotUuid"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "ok")],
        },
        Case {
            name: "uuid with more after it",
            input: typed("uniqueidentifier", V::Other, "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11x"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "NotUuid")],
        },
        Case {
            name: "enum label",
            input: Typed { type_name: "enum('a','b')", kind: V::Text, labels: &["a", "b"], text: "A" },
            expect: &[
                (Pg, "NotLabel"),
                (MySql, "NotLabel"),
                (MariaDb, "NotLabel"),
                (Sqlite, "NotLabel"),
                (Engine::SqlServer, "NotLabel"),
            ],
        },
        Case {
            name: "json",
            input: typed("json", V::Json, "{"),
            expect: &[(Pg, "ok"), (MySql, "ok"), (MariaDb, "ok"), (Sqlite, "ok"), (Engine::SqlServer, "ok")],
        },
    ]
}

/// A result column copied as SQL, what its values were read in, and values of it to write
/// (`None`: NULL).
pub struct Copied {
    pub columns: &'static [SqlColumn<'static>; 1],
    pub read_in: ReadIn,
    pub server_zone: Option<&'static str>,
    pub values: &'static [Option<&'static str>],
}

/// How the column is copied as SQL on `e`: refused, or each of its values as the SQL literal a
/// copy writes (what `SqlCells::cell` takes, written by `sql_value` in the column's kind), or
/// why not.
pub fn cells(e: Engine, c: &Copied) -> String {
    cells_in(e.dialect(), c)
}

/// [`cells`] in dialect `d`.
pub fn cells_in(d: Dialect, c: &Copied) -> String {
    let kind = Kind::from(c.columns[0].kind);
    match sql_cells(d, c.columns, &c.read_in, c.server_zone) {
        Err(refused) => format!("refused {refused:?}"),
        Ok(cells) => c
            .values
            .iter()
            .map(|v| match v {
                None => sql_value(d, kind, None),
                Some(v) => match cells.cell(0, v) {
                    Ok(taken) => sql_value(d, kind, Some(&taken)),
                    Err(refused) => format!("{:?}", refused.why),
                },
            })
            .collect::<Vec<_>>()
            .join(" | "),
    }
}

const fn column(name: &'static str, type_name: &'static str, kind: ValueKind) -> SqlColumn<'static> {
    SqlColumn {
        name,
        type_name,
        kind,
        auto_increment: false,
        ascii_whole_only: false,
        undecodable: false,
        may_be_cut: false,
    }
}

fn read_in(time_zone: &str, charset: &str) -> ReadIn {
    ReadIn::Values(SessionValues { time_zone: time_zone.to_string(), charset: charset.to_string() })
}

fn copied(
    columns: &'static [SqlColumn<'static>; 1],
    read_in: ReadIn,
    values: &'static [Option<&'static str>],
) -> Copied {
    Copied { columns, read_in, server_zone: None, values }
}

const FLOAT: &[SqlColumn; 1] = &[column("f", "float", ValueKind::Float)];
const DOUBLE: &[SqlColumn; 1] = &[column("f", "double", ValueKind::Float)];
const TIMESTAMP: &[SqlColumn; 1] = &[column("at", "timestamp", ValueKind::TimestampTz)];
const TEXT: &[SqlColumn; 1] = &[column("t", "varchar", ValueKind::Text)];
const BYTES: &[SqlColumn; 1] = &[column("b", "varbinary", ValueKind::Bytes)];
const BITS: &[SqlColumn; 1] = &[column("bits", "bit(3)", ValueKind::Bit)];
const BYTEA: &[SqlColumn; 1] = &[column("b", "bytea", ValueKind::Bytes)];
const BOOL: &[SqlColumn; 1] = &[column("ok", "boolean", ValueKind::Bool)];
const DATETIME: &[SqlColumn; 1] = &[column("dt", "datetime", ValueKind::Timestamp)];
const DATE: &[SqlColumn; 1] = &[column("d", "date", ValueKind::Date)];
const TIME: &[SqlColumn; 1] = &[column("t", "time", ValueKind::Time)];
const VARIANT: &[SqlColumn; 1] = &[column("v", "sql_variant", ValueKind::Other)];
const GEOMETRY: &[SqlColumn; 1] = &[column("g", "geometry", ValueKind::Bytes)];
const SERIAL: &[SqlColumn; 1] = &[SqlColumn {
    name: "id",
    type_name: "int",
    kind: ValueKind::Integer,
    auto_increment: true,
    ascii_whole_only: false,
    undecodable: false,
    may_be_cut: false,
}];
const SERIAL_TEXT: &[SqlColumn; 1] = &[SqlColumn {
    name: "code",
    type_name: "varchar",
    kind: ValueKind::Text,
    auto_increment: true,
    ascii_whole_only: false,
    undecodable: false,
    may_be_cut: false,
}];

pub fn cells_cases() -> Vec<Case<Copied>> {
    vec![
        Case {
            name: "float",
            input: copied(FLOAT, read_in("+00:00", "utf8mb4"), &[Some("0.1")]),
            expect: &[
                (Pg, "0.1"),
                (MySql, "refused Refused { column: \"f\", why: Float }"),
                (MariaDb, "refused Refused { column: \"f\", why: Float }"),
                (Sqlite, "0.1"),
                (Engine::SqlServer, "0.1"),
            ],
        },
        Case {
            name: "double",
            input: copied(DOUBLE, read_in("+00:00", "utf8mb4"), &[Some("0.1")]),
            expect: &[(Pg, "0.1"), (MySql, "0.1"), (MariaDb, "0.1"), (Sqlite, "0.1"), (Engine::SqlServer, "0.1")],
        },
        Case {
            name: "timestamp in a fixed offset",
            input: copied(
                TIMESTAMP,
                read_in("+05:30", "utf8mb4"),
                &[Some("2026-11-18 10:00:00"), Some("0000-00-00 00:00:00")],
            ),
            expect: &[
                (Pg, "'2026-11-18 10:00:00' | '0000-00-00 00:00:00'"),
                (MySql, "'2026-11-18 10:00:00+05:30' | '0000-00-00 00:00:00'"),
                (MariaDb, "'2026-11-18 10:00:00+05:30' | '0000-00-00 00:00:00'"),
                (Sqlite, "'2026-11-18 10:00:00' | '0000-00-00 00:00:00'"),
                (Engine::SqlServer, "N'2026-11-18T10:00:00' | N'0000-00-00T00:00:00'"),
            ],
        },
        Case {
            name: "timestamp in utc",
            input: copied(TIMESTAMP, read_in("UTC", "utf8mb4"), &[Some("2026-11-18 10:00:00")]),
            expect: &[
                (Pg, "'2026-11-18 10:00:00'"),
                (MySql, "'2026-11-18 10:00:00+00:00'"),
                (MariaDb, "'2026-11-18 10:00:00+00:00'"),
                (Sqlite, "'2026-11-18 10:00:00'"),
                (Engine::SqlServer, "N'2026-11-18T10:00:00'"),
            ],
        },
        Case {
            name: "timestamp in the server's zone",
            input: Copied {
                columns: TIMESTAMP,
                read_in: read_in("SYSTEM", "utf8mb4"),
                server_zone: Some("-03:00"),
                values: &[Some("2026-11-18 10:00:00")],
            },
            expect: &[
                (Pg, "'2026-11-18 10:00:00'"),
                (MySql, "'2026-11-18 10:00:00-03:00'"),
                (MariaDb, "'2026-11-18 10:00:00-03:00'"),
                (Sqlite, "'2026-11-18 10:00:00'"),
                (Engine::SqlServer, "N'2026-11-18T10:00:00'"),
            ],
        },
        Case {
            name: "timestamp in a zone with daylight saving",
            input: copied(TIMESTAMP, read_in("Europe/Berlin", "utf8mb4"), &[Some("2026-11-18 10:00:00")]),
            expect: &[
                (Pg, "'2026-11-18 10:00:00'"),
                (MySql, "refused Refused { column: \"at\", why: TimeZone(\"Europe/Berlin\") }"),
                (MariaDb, "refused Refused { column: \"at\", why: TimeZone(\"Europe/Berlin\") }"),
                (Sqlite, "'2026-11-18 10:00:00'"),
                (Engine::SqlServer, "N'2026-11-18T10:00:00'"),
            ],
        },
        Case {
            name: "timestamp read in unknown values",
            input: copied(TIMESTAMP, ReadIn::Unknown, &[Some("2026-11-18 10:00:00")]),
            expect: &[
                (Pg, "'2026-11-18 10:00:00'"),
                (MySql, "refused Refused { column: \"at\", why: SessionUnknown }"),
                (MariaDb, "refused Refused { column: \"at\", why: SessionUnknown }"),
                (Sqlite, "'2026-11-18 10:00:00'"),
                (Engine::SqlServer, "N'2026-11-18T10:00:00'"),
            ],
        },
        Case {
            name: "timestamp read in changed values",
            input: copied(TIMESTAMP, ReadIn::Changed, &[Some("2026-11-18 10:00:00")]),
            expect: &[
                (Pg, "'2026-11-18 10:00:00'"),
                (MySql, "refused Refused { column: \"at\", why: SessionChanged }"),
                (MariaDb, "refused Refused { column: \"at\", why: SessionChanged }"),
                (Sqlite, "'2026-11-18 10:00:00'"),
                (Engine::SqlServer, "N'2026-11-18T10:00:00'"),
            ],
        },
        Case {
            name: "text in utf8mb4",
            input: copied(TEXT, read_in("+00:00", "utf8mb4"), &[Some("it's")]),
            expect: &[
                (Pg, "'it''s'"),
                (MySql, "'it''s'"),
                (MariaDb, "'it''s'"),
                (Sqlite, "'it''s'"),
                (Engine::SqlServer, "N'it''s'"),
            ],
        },
        Case {
            name: "text spelled as another kind is shown",
            input: copied(TEXT, read_in("+00:00", "utf8mb4"), &[Some("0x0A"), Some("Inf"), Some("-Inf"), Some("0x0")]),
            expect: &[
                (Pg, "'0x0A' | 'Inf' | '-Inf' | '0x0'"),
                (MySql, "'0x0A' | 'Inf' | '-Inf' | '0x0'"),
                (MariaDb, "'0x0A' | 'Inf' | '-Inf' | '0x0'"),
                (Sqlite, "ShownAlike | ShownAlike | ShownAlike | '0x0'"),
                (Engine::SqlServer, "N'0x0A' | N'Inf' | N'-Inf' | N'0x0'"),
            ],
        },
        Case {
            name: "text in latin1",
            input: copied(TEXT, read_in("+00:00", "latin1"), &[Some("x")]),
            expect: &[
                (Pg, "'x'"),
                (MySql, "Charset(\"latin1\")"),
                (MariaDb, "Charset(\"latin1\")"),
                (Sqlite, "'x'"),
                (Engine::SqlServer, "N'x'"),
            ],
        },
        Case {
            name: "text read in unknown values",
            input: copied(TEXT, ReadIn::Unknown, &[Some("x")]),
            expect: &[
                (Pg, "'x'"),
                (MySql, "SessionUnknown"),
                (MariaDb, "SessionUnknown"),
                (Sqlite, "'x'"),
                (Engine::SqlServer, "N'x'"),
            ],
        },
        Case {
            name: "text read in changed values",
            input: copied(TEXT, ReadIn::Changed, &[Some("x")]),
            expect: &[
                (Pg, "'x'"),
                (MySql, "SessionChanged"),
                (MariaDb, "SessionChanged"),
                (Sqlite, "'x'"),
                (Engine::SqlServer, "N'x'"),
            ],
        },
        Case {
            name: "bytes",
            input: copied(BYTES, read_in("+00:00", "utf8mb4"), &[Some("0x0A"), Some("\\x0a")]),
            expect: &[
                (Pg, "'0x0A' | E'\\\\x0a'"),
                (MySql, "X'0A' | NotShownWhole"),
                (MariaDb, "X'0A' | NotShownWhole"),
                (Sqlite, "ShownAlike | '\\x0a'"),
                (Engine::SqlServer, "0x0A | NotShownWhole"),
            ],
        },
        Case {
            name: "auto_increment",
            input: copied(SERIAL, read_in("+00:00", "utf8mb4"), &[Some("0"), Some("5")]),
            expect: &[
                (Pg, "0 | 5"),
                (MySql, "AutoIncrementZero | 5"),
                (MariaDb, "AutoIncrementZero | 5"),
                (Sqlite, "0 | 5"),
                (Engine::SqlServer, "0 | 5"),
            ],
        },
        Case {
            name: "auto_increment read in unknown values",
            input: copied(SERIAL, ReadIn::Unknown, &[Some("0")]),
            expect: &[
                (Pg, "0"),
                (MySql, "AutoIncrementZero"),
                (MariaDb, "AutoIncrementZero"),
                (Sqlite, "0"),
                (Engine::SqlServer, "0"),
            ],
        },
        Case {
            name: "auto_increment text",
            input: copied(SERIAL_TEXT, read_in("+00:00", "utf8mb4"), &[Some("0")]),
            expect: &[
                (Pg, "'0'"),
                (MySql, "AutoIncrementZero"),
                (MariaDb, "AutoIncrementZero"),
                (Sqlite, "'0'"),
                (Engine::SqlServer, "N'0'"),
            ],
        },
        Case {
            name: "null",
            input: copied(TEXT, read_in("+00:00", "utf8mb4"), &[None]),
            expect: &[(Pg, "NULL"), (MySql, "NULL"), (MariaDb, "NULL"), (Sqlite, "NULL"), (Engine::SqlServer, "NULL")],
        },
        Case {
            name: "negative zero",
            input: copied(DOUBLE, read_in("+00:00", "utf8mb4"), &[Some("-0"), Some("-0.0"), Some("0"), None]),
            expect: &[
                (Pg, "'-0' | '-0.0' | 0 | NULL"),
                (MySql, "'-0' | '-0.0' | 0 | NULL"),
                (MariaDb, "'-0' | '-0.0' | 0 | NULL"),
                (Sqlite, "'-0' | '-0.0' | 0 | NULL"),
                (Engine::SqlServer, "N'-0' | N'-0.0' | 0 | NULL"),
            ],
        },
        Case {
            name: "bits",
            input: copied(BITS, read_in("+00:00", "utf8mb4"), &[Some("b'101'"), Some("101"), None]),
            expect: &[
                (Pg, "'b''101''' | '101' | NULL"),
                (MySql, "b'101' | NotShownWhole | NULL"),
                (MariaDb, "b'101' | NotShownWhole | NULL"),
                (Sqlite, "'b''101''' | '101' | NULL"),
                (Engine::SqlServer, "N'b''101''' | N'101' | NULL"),
            ],
        },
        Case {
            name: "postgres bytes",
            input: copied(BYTEA, read_in("+00:00", "utf8mb4"), &[Some("\\x0a")]),
            expect: &[
                (Pg, "E'\\\\x0a'"),
                (MySql, "NotShownWhole"),
                (MariaDb, "NotShownWhole"),
                (Sqlite, "'\\x0a'"),
                (Engine::SqlServer, "NotShownWhole"),
            ],
        },
        Case {
            name: "bool",
            input: copied(BOOL, read_in("+00:00", "utf8mb4"), &[Some("true"), Some("1")]),
            expect: &[
                (Pg, "true | '1'"),
                (MySql, "true | '1'"),
                (MariaDb, "true | '1'"),
                (Sqlite, "'true' | '1'"),
                (Engine::SqlServer, "1 | N'1'"),
            ],
        },
        // SQL Server reads a `datetime` written with a space by the session's `DATEFORMAT` (1
        // February under `SET LANGUAGE British`), and with a `T` alike under every setting.
        Case {
            name: "date and time without a zone",
            input: copied(
                DATETIME,
                read_in("+00:00", "utf8mb4"),
                &[Some("2026-01-02 10:00:00.000"), Some("2026-01-13 23:59:59.997"), None],
            ),
            expect: &[
                (Pg, "'2026-01-02 10:00:00.000' | '2026-01-13 23:59:59.997' | NULL"),
                (MySql, "'2026-01-02 10:00:00.000' | '2026-01-13 23:59:59.997' | NULL"),
                (MariaDb, "'2026-01-02 10:00:00.000' | '2026-01-13 23:59:59.997' | NULL"),
                (Sqlite, "'2026-01-02 10:00:00.000' | '2026-01-13 23:59:59.997' | NULL"),
                (Engine::SqlServer, "N'2026-01-02T10:00:00.000' | N'2026-01-13T23:59:59.997' | NULL"),
            ],
        },
        // A date alone: SQL Server writes it as a typed literal, which every setting reads alike
        // also when it goes into a `datetime` (`N'2026-01-02'` there is 1 February under
        // `SET LANGUAGE British`) or into text. A time alone reads alike under every setting.
        Case {
            name: "date alone",
            input: copied(DATE, read_in("+00:00", "utf8mb4"), &[Some("2026-01-02"), None]),
            expect: &[
                (Pg, "'2026-01-02' | NULL"),
                (MySql, "'2026-01-02' | NULL"),
                (MariaDb, "'2026-01-02' | NULL"),
                (Sqlite, "'2026-01-02' | NULL"),
                (Engine::SqlServer, "CAST(N'2026-01-02' AS date) | NULL"),
            ],
        },
        Case {
            name: "time alone",
            input: copied(TIME, read_in("+00:00", "utf8mb4"), &[Some("10:00:00.1234567")]),
            expect: &[
                (Pg, "'10:00:00.1234567'"),
                (MySql, "'10:00:00.1234567'"),
                (MariaDb, "'10:00:00.1234567'"),
                (Sqlite, "'10:00:00.1234567'"),
                (Engine::SqlServer, "N'10:00:00.1234567'"),
            ],
        },
        // SQL Server's `sql_variant` is shown as the value it holds, and would be written as text
        // (`N'5'`, which the column stores as `nvarchar`): refused, NULL written.
        Case {
            name: "sql_variant",
            input: copied(VARIANT, read_in("+00:00", "utf8mb4"), &[Some("5"), Some("0xABCD"), None]),
            expect: &[
                (Pg, "'5' | '0xABCD' | NULL"),
                (MySql, "'5' | '0xABCD' | NULL"),
                (MariaDb, "'5' | '0xABCD' | NULL"),
                (Sqlite, "'5' | ShownAlike | NULL"),
                (Engine::SqlServer, "Variant | Variant | NULL"),
            ],
        },
        // A MySQL-family session whose results are binary (`SET NAMES binary`) gets text, and
        // MariaDB's `INET6`, `UUID` and `INET4`, as bytes: bytes of a string type are not copied
        // then, nor from results read in values not known. A geometry is bytes in every session.
        Case {
            name: "bytes read with binary results",
            input: copied(BYTES, read_in("+00:00", "binary"), &[Some("0x0A"), None]),
            expect: &[
                (Pg, "'0x0A' | NULL"),
                (MySql, "BinaryResults | NULL"),
                (MariaDb, "BinaryResults | NULL"),
                (Sqlite, "ShownAlike | NULL"),
                (Engine::SqlServer, "0x0A | NULL"),
            ],
        },
        Case {
            name: "bytes read in unknown values",
            input: copied(BYTES, ReadIn::Unknown, &[Some("0x0A")]),
            expect: &[
                (Pg, "'0x0A'"),
                (MySql, "SessionUnknown"),
                (MariaDb, "SessionUnknown"),
                (Sqlite, "ShownAlike"),
                (Engine::SqlServer, "0x0A"),
            ],
        },
        Case {
            name: "geometry read with binary results",
            input: copied(GEOMETRY, read_in("+00:00", "binary"), &[Some("0x0A")]),
            expect: &[
                (Pg, "'0x0A'"),
                (MySql, "X'0A'"),
                (MariaDb, "X'0A'"),
                (Sqlite, "ShownAlike"),
                (Engine::SqlServer, "0x0A"),
            ],
        },
    ]
}

/// The answer to whether the server of a session of column `e` reads a time zone offset in a
/// `TIMESTAMP` value, by the rules of `e`'s engine (`ValueRules::zoned_literal`): PostgreSQL
/// 17.2, MySQL 8.4.6, 8.0.18 and 8.0.19, MariaDB 11.4.13, each reached directly, or a version not
/// known; `Unknown(NotChecked)` for a session that has not said what its server is.
fn offsets(e: Engine) -> datarig_core::engine::Support {
    use datarig_core::engine::{
        EngineFacts, EngineId, Fact, MssqlFacts, MyFacts, PgFacts, ServerFacts, SqliteFacts, Topology, Version, Why,
    };
    let pg = || EngineFacts::Postgres(PgFacts::default());
    let my = |greeting, v: Version| EngineFacts::MySql(MyFacts::new(v, greeting));
    let maria = |v: Version| EngineFacts::MariaDb(MyFacts::new(v, EngineId::MariaDb));
    let known = |major, minor, patch| Fact::Known(Version::new(major, minor, patch));
    let (version, detail) = match e {
        Engine::Pg => (known(17, 2, 0), pg()),
        Engine::PgVersionUnknown => (Fact::Unknown(Why::VersionUnknown), pg()),
        Engine::MySql => (known(8, 4, 6), my(EngineId::MySql, Version::new(8, 4, 6))),
        Engine::MySql8018 => (known(8, 0, 18), my(EngineId::MySql, Version::new(8, 0, 18))),
        Engine::MySql8019 => (known(8, 0, 19), my(EngineId::MySql, Version::new(8, 0, 19))),
        Engine::MySqlVersionUnknown => (Fact::Unknown(Why::VersionUnknown), my(EngineId::MySql, Version::new(8, 4, 6))),
        Engine::MySqlVersionsDisagree => {
            (Fact::Unknown(Why::VersionsDisagree), my(EngineId::MySql, Version::new(8, 0, 36)))
        }
        Engine::MySqlEnginesDisagree => {
            (Fact::Unknown(Why::EnginesDisagree), my(EngineId::MariaDb, Version::new(8, 0, 36)))
        }
        Engine::MySqlNotChecked => return Fact::Unknown(Why::NotChecked),
        Engine::MariaDb => (known(11, 4, 13), maria(Version::new(11, 4, 13))),
        Engine::MariaDbVersionUnknown => (Fact::Unknown(Why::VersionUnknown), maria(Version::new(11, 4, 13))),
        Engine::MariaDbVersionsDisagree => (Fact::Unknown(Why::VersionsDisagree), maria(Version::new(11, 8, 0))),
        Engine::Sqlite => (known(3, 51, 0), EngineFacts::Sqlite(SqliteFacts::default())),
        Engine::SqliteVersionUnknown => {
            (Fact::Unknown(Why::VersionUnknown), EngineFacts::Sqlite(SqliteFacts::default()))
        }
        Engine::SqlServer => (known(16, 0, 4135), EngineFacts::SqlServer(MssqlFacts::default())),
        Engine::SqlServerVersionUnknown => {
            (Fact::Unknown(Why::VersionUnknown), EngineFacts::SqlServer(MssqlFacts::default()))
        }
        other => panic!("{other:?} is not a column of the SQL literal table"),
    };
    let facts = ServerFacts {
        version,
        version_text: None,
        provider: Fact::Unknown(Why::NotChecked),
        topology: Fact::Known(Topology::Direct),
        detail,
    };
    e.dialect().engine().spec().values.zoned_literal(&facts)
}

/// How the column's values are written into SQL text on `e` (`SqlCells::literal` with the
/// answer of [`offsets`], written by `sql_value` in the column's kind): refused, or each value's
/// literal or why not.
pub fn literal(e: Engine, c: &Copied) -> String {
    let d = e.dialect();
    let kind = Kind::from(c.columns[0].kind);
    let offsets = offsets(e);
    match sql_cells(d, c.columns, &c.read_in, c.server_zone) {
        Err(refused) => format!("refused {refused:?}"),
        Ok(cells) => c
            .values
            .iter()
            .map(|v| match v {
                None => sql_value(d, kind, None),
                Some(v) => match cells.literal(0, v, &offsets) {
                    Ok(taken) => sql_value(d, kind, Some(&taken)),
                    Err(refused) => format!("{:?}", refused.why),
                },
            })
            .collect::<Vec<_>>()
            .join(" | "),
    }
}

/// The columns every case of the SQL literal table is recorded on (golden): its engines, the
/// sessions whose version is not known, and MySQL either side of 8.0.19.
pub const LITERAL_ENGINES: [Engine; 14] = [
    Pg,
    MySql,
    MariaDb,
    Engine::PgVersionUnknown,
    Engine::MySqlVersionUnknown,
    Engine::MariaDbVersionUnknown,
    Engine::MySqlVersionsDisagree,
    Engine::MariaDbVersionsDisagree,
    Engine::MySql8018,
    Engine::MySql8019,
    Engine::MySqlEnginesDisagree,
    Engine::MySqlNotChecked,
    Engine::Sqlite,
    Engine::SqliteVersionUnknown,
];

pub fn literal_cases() -> Vec<Case<Copied>> {
    const VALUES: &[Option<&str>] = &[Some("2024-01-01 10:00:00"), None, Some("0000-00-00 00:00:00")];
    const WRITTEN: &str = "'2024-01-01 10:00:00+02:00' | NULL | '0000-00-00 00:00:00'";
    const OLD: &str = "NoOffsetLiteral(VersionTooOld { needed: Version { major: 8, minor: 0, patch: 19 } }) | NULL | '0000-00-00 00:00:00'";
    const NOT_ON_ENGINE: &str = "NoOffsetLiteral(NotOnEngine) | NULL | '0000-00-00 00:00:00'";
    vec![
        Case {
            name: "timestamp read in a fixed zone",
            input: copied(TIMESTAMP, read_in("+02:00", "utf8mb4"), VALUES),
            expect: &[
                (Pg, "'2024-01-01 10:00:00' | NULL | '0000-00-00 00:00:00'"),
                (MySql, WRITTEN),
                (MariaDb, NOT_ON_ENGINE),
                (Engine::PgVersionUnknown, "'2024-01-01 10:00:00' | NULL | '0000-00-00 00:00:00'"),
                (Engine::MySqlVersionUnknown, "NoOffsetLiteral(VersionUnknown) | NULL | '0000-00-00 00:00:00'"),
                (Engine::MariaDbVersionUnknown, NOT_ON_ENGINE),
                (Engine::MySqlVersionsDisagree, "NoOffsetLiteral(VersionsDisagree) | NULL | '0000-00-00 00:00:00'"),
                (Engine::MariaDbVersionsDisagree, NOT_ON_ENGINE),
                (Engine::MySql8018, OLD),
                (Engine::MySql8019, WRITTEN),
                (Engine::MySqlEnginesDisagree, "NoOffsetLiteral(EnginesDisagree) | NULL | '0000-00-00 00:00:00'"),
                (Engine::MySqlNotChecked, "NoOffsetLiteral(NotChecked) | NULL | '0000-00-00 00:00:00'"),
                (Sqlite, "'2024-01-01 10:00:00' | NULL | '0000-00-00 00:00:00'"),
                (SqliteVersionUnknown, "'2024-01-01 10:00:00' | NULL | '0000-00-00 00:00:00'"),
                (Engine::SqlServer, "N'2024-01-01T10:00:00' | NULL | N'0000-00-00T00:00:00'"),
                (Engine::SqlServerVersionUnknown, "N'2024-01-01T10:00:00' | NULL | N'0000-00-00T00:00:00'"),
            ],
        },
        Case {
            name: "timestamp read in a zone with daylight saving",
            input: copied(TIMESTAMP, read_in("Europe/Berlin", "utf8mb4"), VALUES),
            expect: &[
                (Pg, "'2024-01-01 10:00:00' | NULL | '0000-00-00 00:00:00'"),
                (MySql, BERLIN),
                (MariaDb, BERLIN),
                (Engine::PgVersionUnknown, "'2024-01-01 10:00:00' | NULL | '0000-00-00 00:00:00'"),
                (Engine::MySqlVersionUnknown, BERLIN),
                (Engine::MariaDbVersionUnknown, BERLIN),
                (Engine::MySqlVersionsDisagree, BERLIN),
                (Engine::MariaDbVersionsDisagree, BERLIN),
                (Engine::MySql8018, BERLIN),
                (Engine::MySql8019, BERLIN),
                (Engine::MySqlEnginesDisagree, BERLIN),
                (Engine::MySqlNotChecked, BERLIN),
                (Sqlite, "'2024-01-01 10:00:00' | NULL | '0000-00-00 00:00:00'"),
                (SqliteVersionUnknown, "'2024-01-01 10:00:00' | NULL | '0000-00-00 00:00:00'"),
                (Engine::SqlServer, "N'2024-01-01T10:00:00' | NULL | N'0000-00-00T00:00:00'"),
                (Engine::SqlServerVersionUnknown, "N'2024-01-01T10:00:00' | NULL | N'0000-00-00T00:00:00'"),
            ],
        },
    ]
}

/// A `TIMESTAMP` column read in Europe/Berlin: refused as a whole, whatever the server reads.
const BERLIN: &str = "refused Refused { column: \"at\", why: TimeZone(\"Europe/Berlin\") }";
