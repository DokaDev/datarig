//! SQL Server's row of the registry. A profile reaches one database of a server (or of Azure SQL
//! Database or Managed Instance) over TDS. What the app does not do on SQL Server yet says so
//! ([`Why::NotBuilt`]); what the engine has no such thing for says that ([`Why::NotOnEngine`]).
//!
//! Read-only profiles are refused on SQL Server: no setting of a session makes it read-only
//! (`ApplicationIntent=ReadOnly` only routes a login to a readable secondary; a primary or a lone
//! server still writes), and a database's own read-only state covers that one database, not the
//! others a statement may name.

use super::{
    CancelRules, CatalogueRules, CountInTx, DdlOfIndex, DdlRules, DdlToConsole, EngineId, EngineSpec, Fact,
    FilterCalls, FormFields, InputRules, NameMatch, OpenVerdict, PresetSettings, ReadOnlyProof, ResultTables,
    RiskRules, ServerFacts, SessionRules, SortRules, Support, TextRules, Transport, TxRules, TxStatement, TxVerdict,
    TypedName, ValueRules, Why,
};
use crate::driver::{Hierarchy, ReadIn, ServerMessage, SessionRole, ValueKind};
use crate::edit::input::{self, TypeName};
use crate::edit::{BitsForm, BytesForm, Invalid, TableColumn};
use crate::export::{self, Kind, Refused, Rule, SqlCells, SqlColumn};
use crate::profile::dsn::Scheme;
use crate::profile::session::Wait;
use crate::query::Nulls;
use crate::sql::dialect::{Dialect, DollarQuotes, Language};
use crate::sql::ident;
use crate::sql::risk::Classifier;
use crate::sql::risk::mysql::Judged;
use std::time::Duration;

pub static SPEC: EngineSpec = EngineSpec {
    id: EngineId::SqlServer,
    key: "sqlserver",
    aliases: &["mssql"],
    family: &[EngineId::SqlServer],
    url_schemes: &["sqlserver", "mssql"],
    transport: Transport::Network { scheme: Scheme::SqlServer, ssh: true },
    preset_key: "sqlserver",
    form_key: "sqlserver",
    hierarchy: Hierarchy::DatabaseSchema,
    language: Language::Sql(Dialect::Mssql),
    form: MSSQL_FORM,
    text: &MssqlText,
    risk: &MssqlRisk,
    tx: &MssqlTx,
    session: &MssqlSession,
    cancel: &MssqlCancel,
    values: &MssqlValues,
    export: Fact::No(Why::NotBuilt),
    edit: Fact::No(Why::NotBuilt),
    catalogue: &MssqlCatalogue,
    ddl: Fact::Known(&MssqlDdl),
    sort: &MssqlSort,
    filter: Fact::No(Why::NotBuilt),
    plan: Fact::No(Why::NotBuilt),
    monitor: Fact::No(Why::NotBuilt),
};

/// The engine-only fields of the profile form: none (TDS has no statement cache of the client's
/// and no server key to pin).
const MSSQL_FORM: FormFields = FormFields { statement_cache: false, server_key: false };

/// Why a session of a read-only profile does not open on SQL Server, whatever its connection
/// proved (see the module's docs).
pub const READ_ONLY_REFUSED: &str = "datarig cannot keep a SQL Server session read-only yet";

/// How SQL Server's text is read.
struct MssqlText;

impl TextRules for MssqlText {
    /// Never: `$` starts money (`$1.00`) or a pseudo-column (`$action`) in T-SQL.
    fn dollar_quotes(&self, _: &ServerFacts) -> DollarQuotes {
        DollarQuotes::NotRead
    }

    /// Not located: no driver reads where the server's error is yet (its line number counts
    /// from the batch's start).
    fn error_offset(&self, _: &str, _: &ServerMessage) -> Option<(usize, Option<usize>)> {
        None
    }
}

/// How SQL Server's statements are judged: by the tokens of the text
/// ([`crate::sql::risk::mssql`]).
struct MssqlRisk;

impl RiskRules for MssqlRisk {
    fn new_classifier(&self, d: Dialect, j: Judged) -> Classifier {
        match j {
            // SQL Server has no sibling engine: its text is judged on its own rules.
            Judged::Own | Judged::WithSibling => Classifier::new(Language::Sql(d)),
        }
    }

    /// Not built: read-only profiles do not open on SQL Server.
    fn read_only_calls(&self) -> Support {
        Fact::No(Why::NotBuilt)
    }

    /// Never: SQL Server's results are not checked for their text style.
    fn rerun_style(&self, _: &str) -> Option<bool> {
        None
    }

    /// None either way: no filter is written on SQL Server yet.
    fn filter_calls(&self) -> FilterCalls {
        FilterCalls { allowed: &[], refused: &[] }
    }

    /// Never: no sibling engine runs it.
    fn refuses_m_bang(&self, _: Judged) -> bool {
        false
    }

    /// Never: read-only profiles do not open on SQL Server, so no call is refused for one.
    fn stored_call_hint(&self, _: Judged, _: &str) -> bool {
        false
    }
}

/// How long a session may take to answer the rollback of an idle transaction: the server
/// undoes the transaction's log records before it answers, as long as they took.
const TX_ROLLBACK_ANSWER_WAIT: Duration = Duration::from_secs(60);

/// How SQL Server's statements stand to the transaction open on a session.
struct MssqlTx;

impl TxRules for MssqlTx {
    /// Nothing is refused, asked about or noted: what cannot run in a transaction (`CREATE
    /// DATABASE`, `BACKUP`, `RESTORE`, …) the server refuses itself, and nothing commits by
    /// itself.
    fn statement(&self, _: &TxStatement) -> TxVerdict {
        TxVerdict::default()
    }

    fn rollback_wait(&self) -> Duration {
        TX_ROLLBACK_ANSWER_WAIT
    }

    /// Always: a limit is for the statement alone.
    fn count_in_tx(&self) -> CountInTx {
        CountInTx::Limited
    }

    /// Yes: under `READ COMMITTED` without row versioning a read waits for the rows it reads,
    /// and under `REPEATABLE READ` or `SERIALIZABLE` it holds its locks to the transaction's
    /// end.
    fn reads_lock_rows(&self) -> bool {
        true
    }

    /// Not built.
    fn manual_commit(&self) -> Support {
        Fact::No(Why::NotBuilt)
    }
}

/// What SQL Server's sessions may be given.
struct MssqlSession;

impl SessionRules for MssqlSession {
    /// None: the server ends no idle session by a setting of the session's.
    fn server_idle_limit(&self) -> Support {
        Fact::No(Why::NotOnEngine)
    }

    /// Never, for any role and whatever the connection proved ([`READ_ONLY_REFUSED`]).
    fn read_only_open(&self, role: SessionRole, _: ReadOnlyProof) -> OpenVerdict {
        match role {
            SessionRole::Query | SessionRole::Meta | SessionRole::Monitor => {
                OpenVerdict::Refused(READ_ONLY_REFUSED.to_string())
            }
        }
    }

    fn settings(&self) -> &'static PresetSettings {
        &MSSQL_SETTINGS
    }
}

/// The settings of SQL Server's presets the app reads: `SET LOCK_TIMEOUT`, one limit for every
/// lock wait; the server has no idle limit of a session's.
static MSSQL_SETTINGS: PresetSettings =
    PresetSettings { idle: &[], lock_waits: &[("lock_timeout", 0..2)], wait: mssql_wait };

/// The limit `value` (as written) of `SET LOCK_TIMEOUT` sets: a whole number of milliseconds,
/// from 0 (a lock held elsewhere fails the statement at once) up to the largest the server
/// takes; `-1` waits for ever. Any other form is `Unknown` on purpose.
fn mssql_wait(value: &str) -> Wait {
    let digits = |t: &str| !t.is_empty() && t.len() <= 10 && t.bytes().all(|b| b.is_ascii_digit());
    match value.parse::<i64>() {
        Ok(-1) if value == "-1" => Wait::NoLimit,
        Ok(n) if digits(value) && (0..=i64::from(i32::MAX)).contains(&n) => {
            Wait::Limit(Duration::from_millis(n.unsigned_abs()))
        }
        _ => Wait::Unknown,
    }
}

/// How SQL Server stops a statement.
struct MssqlCancel;

impl CancelRules for MssqlCancel {
    /// Always: TDS's attention signal, sent on the session's own connection, stops its batch on
    /// every version.
    fn server_cancel(&self, _: &ServerFacts) -> Support {
        Fact::Known(())
    }
}

/// How SQL Server's values are typed and shown.
struct MssqlValues;

impl ValueRules for MssqlValues {
    fn input(&self) -> &'static dyn InputRules {
        &MssqlInput
    }

    /// Never: the server has no time zone of a session's (`datetimeoffset` carries its own).
    fn shown_in_session_zone(&self, _: ValueKind) -> bool {
        false
    }

    /// `0x`.
    fn bytes_shown_prefix(&self) -> &'static str {
        "0x"
    }

    /// `0x` and upper-case digits.
    fn bytes_shown(&self, b: &[u8]) -> String {
        format!("0x{}", b.iter().map(|b| format!("{b:02X}")).collect::<String>())
    }

    /// A boolean (`bit`) as `1` or `0` (T-SQL has no `TRUE`); bytes shown as `0x…` as they are,
    /// a binary literal; any other value as a Unicode string (`N'…'`, `'` doubled; a backslash
    /// is an ordinary character), so that no character is lost to a code page.
    fn literal(&self, kind: Kind, v: Option<&str>) -> String {
        match v {
            None => "NULL".to_string(),
            Some("true") if kind == Kind::Bool => "1".to_string(),
            Some("false") if kind == Kind::Bool => "0".to_string(),
            Some(v) if export::bare(kind, v) => v.to_string(),
            Some(v) if kind == Kind::Bytes && export::mysql_hex(v) => v.to_string(),
            Some(v) => ident::mssql::quote_literal(v),
        }
    }

    /// Bytes in the form they are shown in; any other value as [`MssqlValues::literal`] writes
    /// it.
    fn sql_cells(&self, columns: &[SqlColumn], _: &ReadIn, _: Option<&str>) -> Result<SqlCells, Refused> {
        let names = columns.iter().map(|c| c.name.to_string()).collect();
        let rules = columns
            .iter()
            .map(|c| match c.kind {
                ValueKind::Bytes => Rule::Shown,
                _ => Rule::Plain,
            })
            .collect();
        Ok(SqlCells { names, rules })
    }

    /// None: an identity column takes a value only under `SET IDENTITY_INSERT … ON`, a statement
    /// of its own.
    fn insert_overriding(&self, _: bool) -> &'static str {
        ""
    }

    /// Yes: a `datetimeoffset` literal with its offset after it is that instant, on every
    /// version.
    fn zoned_literal(&self, _: &ServerFacts) -> Support {
        Fact::Known(())
    }
}

/// The digits of a year SQL Server reads in a date: four (`0001` to `9999`).
const MSSQL_YEAR_DIGITS: std::ops::RangeInclusive<usize> = 4..=4;

/// The digits of a second `datetime2` and `datetimeoffset` keep when the type says none.
const MSSQL_FRACTION_DIGITS: u32 = 7;

/// Whether a value typed into a cell is a value of its column on SQL Server, in the form a
/// result shows it.
struct MssqlInput;

impl InputRules for MssqlInput {
    /// `tinyint` 0 to 255, `smallint`, `int` and `bigint` by their widths.
    fn integer(&self, c: &TableColumn, s: &str) -> Result<(), Invalid> {
        let ty = TypeName::read(&c.column.type_name);
        let digits = input::whole_digits(s)?;
        let range: Option<(i128, i128)> = match ty.name.as_str() {
            "tinyint" => Some((0, 255)),
            "smallint" => Some((i16::MIN.into(), i16::MAX.into())),
            "int" => Some((i32::MIN.into(), i32::MAX.into())),
            "bigint" => Some((i64::MIN.into(), i64::MAX.into())),
            _ => None,
        };
        input::whole_in(s, digits, range, &c.column.type_name)
    }

    /// `decimal` and `numeric` by their precision and scale (18 and 0 when the type says none).
    fn decimal(&self, c: &TableColumn, s: &str) -> Result<(), Invalid> {
        let mut ty = TypeName::read(&c.column.type_name);
        let (_, int, frac) = input::plain_decimal(s).ok_or(Invalid::NotNumber)?;
        if !matches!(ty.name.as_str(), "decimal" | "numeric") {
            return Ok(());
        }
        if ty.args.is_empty() {
            ty.args = vec![18, 0];
        }
        input::decimal_digits(&ty, int, frac)
    }

    /// `real` and `float(n)` up to 24 are single precision, any other `float` double; the
    /// number must be held as typed.
    fn float(&self, c: &TableColumn, s: &str) -> Result<(), Invalid> {
        let ty = TypeName::read(&c.column.type_name);
        let type_name = &c.column.type_name;
        input::float_form(s)?;
        let single = match (ty.name.as_str(), &ty.args[..]) {
            ("real", _) => true,
            ("float", [n]) => *n <= 24,
            _ => false,
        };
        let (_, stored) = input::float_read(s, single, type_name)?;
        if input::digits_of(s).is_none() || input::digits_of(s) != input::digits_of(&stored) {
            return Err(Invalid::Rounded { type_name: type_name.to_string(), stored: input::plain_float(&stored) });
        }
        Ok(())
    }

    /// `YYYY-MM-DD`, years 1 to 9999.
    fn date(&self, s: &str) -> Result<(), Invalid> {
        input::ymd(s, false, MSSQL_YEAR_DIGITS, false).then_some(()).ok_or(Invalid::NotDate)
    }

    /// `YYYY-MM-DD HH:MM:SS[.f]`, at most as many digits of a second as the type keeps, and for
    /// a type with a time zone (`datetimeoffset`) its offset after it.
    fn timestamp(&self, c: &TableColumn, zoned: bool, s: &str) -> Result<(), Invalid> {
        let ty = TypeName::read(&c.column.type_name);
        let (date, rest) = s.split_once(' ').ok_or(Invalid::NotTimestamp)?;
        let (time, offset) = input::split_offset(rest);
        let offset_ok = match offset {
            Some(o) => zoned && input::utc_offset(o),
            None => !zoned,
        };
        if !offset_ok || !input::ymd(date, false, MSSQL_YEAR_DIGITS, false) {
            return Err(Invalid::NotTimestamp);
        }
        input::hms(time, input::fraction_digits(&ty, MSSQL_FRACTION_DIGITS), false).ok_or(Invalid::NotTimestamp)?
    }

    /// `0x` and upper-case hexadecimal digits in pairs.
    fn bytes(&self, s: &str) -> Result<(), Invalid> {
        let hex = s.strip_prefix("0x").filter(|h| h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')));
        hex.is_some_and(|h| h.len() % 2 == 0).then_some(()).ok_or(Invalid::NotBytes { form: BytesForm::ZeroX })
    }

    /// Never a kind of SQL Server's values (`bit` is a boolean).
    fn bits(&self, _: &TableColumn, _: &str) -> Result<(), Invalid> {
        Err(Invalid::NotBits { form: BitsForm::Digits })
    }

    /// No trailing blanks in a fixed-length type (they are padding there), and no longer than
    /// the type.
    fn text(&self, c: &TableColumn, s: &str) -> Result<(), Invalid> {
        let ty = TypeName::read(&c.column.type_name);
        if input::fixed_text(&ty) && s.ends_with(' ') {
            return Err(Invalid::TrailingSpaces);
        }
        input::text_length(&ty, s)
    }

    /// Left to the server.
    fn other(&self, _: &TableColumn, _: &str) -> Result<(), Invalid> {
        Ok(())
    }

    /// Never a kind of SQL Server's values: it has no type of a span of time.
    fn interval(&self, _: &TableColumn, _: &str) -> Result<(), Invalid> {
        Err(Invalid::NotTime)
    }
}

/// How SQL Server's DDL is shown: a view's, a procedure's, a function's and a trigger's text as
/// the server keeps it, a table's statements written from the catalogue, each followed by `GO`.
struct MssqlDdl;

impl DdlRules for MssqlDdl {
    /// Its table's: the table's DDL writes its indexes (one that keeps a constraint is the
    /// table's own), and an index's name is its table's alone.
    fn index_ddl(&self) -> DdlOfIndex {
        DdlOfIndex::Table
    }

    /// As read: every session of the app reads text under `QUOTED_IDENTIFIER ON`; a module made
    /// under other settings says so in a comment before its text.
    fn to_console(&self) -> DdlToConsole {
        DdlToConsole::AsRead
    }

    /// Brackets or double quotes (every session reads text under `QUOTED_IDENTIFIER ON`), with a
    /// schema between a database and a name.
    fn typed_name(&self) -> TypedName {
        TypedName::Brackets
    }
}

/// How SQL Server's catalogue names what a result reads.
struct MssqlCatalogue;

impl CatalogueRules for MssqlCatalogue {
    /// By name: a result's columns say no table's number.
    fn result_tables(&self) -> ResultTables {
        ResultTables::ByName
    }

    /// As written.
    fn short_type(&self, ty: &str) -> String {
        ty.to_string()
    }

    /// Not built: a temporal table's `HIDDEN` period columns, which `SELECT *` leaves out, are
    /// not named by a read.
    fn invisible(&self) -> Fact<()> {
        Fact::No(Why::NotBuilt)
    }
}

/// How SQL Server orders and pages a table's rows.
struct MssqlSort;

impl SortRules for MssqlSort {
    /// Yes: NULL sorts as smaller than any value.
    fn nulls_low(&self) -> bool {
        true
    }

    /// A `CASE` that puts NULLs first or last, then the column: the server has no `NULLS
    /// FIRST`.
    fn nulls_key(&self, col: &str, dir: &str, n: Nulls) -> String {
        match n {
            Nulls::First => format!("CASE WHEN {col} IS NULL THEN 0 ELSE 1 END, {col} {dir}"),
            Nulls::Last => format!("CASE WHEN {col} IS NULL THEN 1 ELSE 0 END, {col} {dir}"),
        }
    }

    /// No: the server has no such syntax.
    fn typed_nulls(&self) -> bool {
        false
    }

    /// Exactly: whether names that differ in case are the same column is the database's
    /// collation's, which the app does not read yet.
    fn names(&self) -> NameMatch {
        NameMatch::Exact
    }

    /// `OFFSET n ROWS`, which the server takes only after an `ORDER BY`.
    fn offset_alone(&self, offset: u64) -> String {
        format!(" OFFSET {offset} ROWS")
    }

    /// Always in brackets: a bare name may be a keyword.
    fn name(&self, d: Dialect, name: &str) -> String {
        d.force_quote_ident(name)
    }

    /// The names of [`BARE_CALLS`].
    fn bare_call(&self, name: &str) -> bool {
        BARE_CALLS.iter().any(|c| c.eq_ignore_ascii_case(name))
    }
}

/// The words the server reads, written bare, as a value of the moment or of the session rather
/// than as a column of that name.
const BARE_CALLS: [&str; 5] = ["CURRENT_TIMESTAMP", "CURRENT_USER", "SESSION_USER", "SYSTEM_USER", "USER"];
