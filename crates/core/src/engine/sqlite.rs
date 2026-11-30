//! SQLite's row of the registry. A profile is one database file, opened in datarig's process
//! with the library compiled in: no server, no network, no other session to watch. What the app
//! does not do on SQLite yet says so ([`Why::NotBuilt`]); what the engine has no such thing for
//! says that ([`Why::NotOnEngine`]).

use super::{
    CancelRules, CatalogueRules, CountInTx, DdlOfIndex, DdlRules, DdlToConsole, EngineId, EngineSpec, Fact,
    FilterCalls, FormFields, InputRules, NameMatch, OpenVerdict, PresetSettings, READ_ONLY_NOT_PROVEN, ReadOnlyProof,
    ResultTables, RiskRules, ServerFacts, SessionRules, SortRules, Support, TextRules, Transport, TxRules, TxStatement,
    TxVerdict, ValueRules, Why,
};
use crate::driver::{Hierarchy, ReadIn, ServerMessage, SessionRole, ValueKind};
use crate::edit::input;
use crate::edit::{BitsForm, BytesForm, Invalid, TableColumn};
use crate::export::{self, Kind, Refused, Rule, SqlCells, SqlColumn};
use crate::profile::session::Wait;
use crate::query::Nulls;
use crate::sql::dialect::{Dialect, DollarQuotes, Language};
use crate::sql::risk::Classifier;
use crate::sql::risk::mysql::Judged;
use std::time::Duration;

pub static SPEC: EngineSpec = EngineSpec {
    id: EngineId::Sqlite,
    key: "sqlite",
    aliases: &["sqlite3"],
    family: &[EngineId::Sqlite],
    url_schemes: &[],
    transport: Transport::File,
    preset_key: "sqlite",
    form_key: "sqlite",
    hierarchy: Hierarchy::SchemaOnly,
    language: Language::Sql(Dialect::Sqlite),
    form: SQLITE_FORM,
    text: &SqliteText,
    risk: &SqliteRisk,
    tx: &SqliteTx,
    session: &SqliteSession,
    cancel: &SqliteCancel,
    values: &SqliteValues,
    export: Fact::No(Why::NotBuilt),
    edit: Fact::No(Why::NotBuilt),
    catalogue: &SqliteCatalogue,
    ddl: Fact::Known(&SqliteDdl),
    sort: &SqliteSort,
    filter: Fact::No(Why::NotBuilt),
    plan: Fact::No(Why::NotBuilt),
    // No server: no other session to list, end or stop.
    monitor: Fact::No(Why::NotOnEngine),
};

/// The engine-only fields of the profile form: none, a file has no server's settings (its form
/// shows the file's path in place of a server's fields).
const SQLITE_FORM: FormFields = FormFields { statement_cache: false, server_key: false };

/// How SQLite's text is read.
struct SqliteText;

impl TextRules for SqliteText {
    /// Never: `$` starts a parameter's name in SQLite.
    fn dollar_quotes(&self, _: &ServerFacts) -> DollarQuotes {
        DollarQuotes::NotRead
    }

    /// Not located: no driver reads where the library's error is yet.
    fn error_offset(&self, _: &str, _: &ServerMessage) -> Option<(usize, Option<usize>)> {
        None
    }
}

/// How SQLite's statements are judged: by the tokens of the text ([`crate::sql::risk::sqlite`]).
struct SqliteRisk;

impl RiskRules for SqliteRisk {
    fn new_classifier(&self, d: Dialect, j: Judged) -> Classifier {
        match j {
            // SQLite has no sibling engine: its text is judged on its own rules.
            Judged::Own | Judged::WithSibling => Classifier::new(Language::Sql(d)),
        }
    }

    /// No: a file has no functions of its own, and the environment's lists name a server's.
    fn read_only_calls(&self) -> Support {
        Fact::No(Why::NotOnEngine)
    }

    /// Never: SQLite's results are not checked for their text style.
    fn rerun_style(&self, _: &str) -> Option<bool> {
        None
    }

    /// None either way: a table's filter is not built on SQLite.
    fn filter_calls(&self) -> FilterCalls {
        FilterCalls { allowed: &[], refused: &[] }
    }

    /// Never: no sibling engine runs it.
    fn refuses_m_bang(&self, _: Judged) -> bool {
        false
    }
}

/// How long a session may take to answer the rollback of an idle transaction: the library
/// rolls back in the app's own process, from its journal.
const TX_ROLLBACK_ANSWER_WAIT: Duration = Duration::from_secs(10);

/// How SQLite's statements stand to the transaction open on a session.
struct SqliteTx;

impl TxRules for SqliteTx {
    /// Nothing is refused, asked about or noted: every statement may run in a transaction, none
    /// commits the open one by itself, and DDL is rolled back with it.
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

    /// Yes: in a transaction, a read holds the file's shared lock until the transaction ends,
    /// and a writer of another connection waits for it.
    fn reads_lock_rows(&self) -> bool {
        true
    }

    /// Not yet: a write's transaction held open by hand would hold the file's write lock.
    fn manual_commit(&self) -> Support {
        // Manual commit on SQLite: not offered yet (Known once it is).
        Fact::No(Why::NotBuilt)
    }
}

/// What SQLite's sessions may be given.
struct SqliteSession;

impl SessionRules for SqliteSession {
    /// None: the library has no server to end a session.
    fn server_idle_limit(&self) -> Support {
        Fact::No(Why::NotOnEngine)
    }

    /// Only a file the connection proved read-only opens, for every role: nothing else makes
    /// a session of a file read-only.
    fn read_only_open(&self, role: SessionRole, proof: ReadOnlyProof) -> OpenVerdict {
        match (role, proof) {
            (SessionRole::Query | SessionRole::Meta | SessionRole::Monitor, ReadOnlyProof::Confirmed) => {
                OpenVerdict::Open
            }
            (SessionRole::Query | SessionRole::Meta | SessionRole::Monitor, ReadOnlyProof::Unconfirmed(detail)) => {
                OpenVerdict::Refused(detail)
            }
            (
                SessionRole::Query | SessionRole::Meta | SessionRole::Monitor,
                ReadOnlyProof::PerTransaction | ReadOnlyProof::NotAsked,
            ) => OpenVerdict::Refused(READ_ONLY_NOT_PROVEN.to_string()),
        }
    }

    fn settings(&self) -> &'static PresetSettings {
        &SQLITE_SETTINGS
    }
}

/// The settings of SQLite's presets the app reads: none (the library has no idle limit, and no
/// pragma a preset may set waits for a lock).
static SQLITE_SETTINGS: PresetSettings = PresetSettings { idle: &[], lock_waits: &[], wait: sqlite_wait };

/// The limit a value sets: never read, as no setting is.
fn sqlite_wait(_: &str) -> Wait {
    Wait::Unknown
}

/// How SQLite stops a statement.
struct SqliteCancel;

impl CancelRules for SqliteCancel {
    /// Always: the library stops a running statement of the connection when interrupted.
    fn server_cancel(&self, _: &ServerFacts) -> Support {
        Fact::Known(())
    }
}

/// How SQLite's values are typed and shown.
struct SqliteValues;

impl ValueRules for SqliteValues {
    fn input(&self) -> &'static dyn InputRules {
        &SqliteInput
    }

    /// Never: the library has no time zone of a session's.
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

    /// Bytes shown as `0x…` as a blob literal (`X'…'`, the value itself); text with a NUL as its
    /// bytes cast to text (the library stops reading SQL text at a NUL); any other value as a
    /// string, `'` doubled (a backslash is an ordinary character).
    fn literal(&self, kind: Kind, v: Option<&str>) -> String {
        match v {
            None => "NULL".to_string(),
            Some(v) if export::bare(kind, v) => v.to_string(),
            Some(v) if kind == Kind::Bytes && export::mysql_hex(v) => format!("X'{}'", &v[2..]),
            Some(v) if v.contains('\0') => {
                format!("CAST(X'{}' AS TEXT)", v.bytes().map(|b| format!("{b:02X}")).collect::<String>())
            }
            Some(v) => Dialect::Sqlite.quote_literal(v),
        }
    }

    /// Bytes in the form they are shown in, every other value as it is.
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

    /// None: the library takes a value for any column.
    fn insert_overriding(&self, _: bool) -> &'static str {
        ""
    }

    /// No: the library has no type of a time with a time zone.
    fn zoned_literal(&self, _: &ServerFacts) -> Support {
        Fact::No(Why::NotOnEngine)
    }
}

/// Whether a value typed into a cell is a value of its column on SQLite: as the library stores
/// it (a 64-bit integer, a double, text, a blob). The kinds the library has no storage class
/// for are refused.
struct SqliteInput;

impl InputRules for SqliteInput {
    /// A 64-bit integer.
    fn integer(&self, c: &TableColumn, s: &str) -> Result<(), Invalid> {
        let digits = input::whole_digits(s)?;
        input::whole_in(s, digits, Some((i64::MIN.into(), i64::MAX.into())), &c.column.type_name)
    }

    /// A number as SQLite writes one.
    fn decimal(&self, _: &TableColumn, s: &str) -> Result<(), Invalid> {
        input::float_form(s)
    }

    /// A double that holds the number as typed.
    fn float(&self, c: &TableColumn, s: &str) -> Result<(), Invalid> {
        let type_name = &c.column.type_name;
        input::float_form(s)?;
        let (_, stored) = input::float_read(s, false, type_name)?;
        if input::digits_of(s).is_none() || input::digits_of(s) != input::digits_of(&stored) {
            return Err(Invalid::Rounded { type_name: type_name.to_string(), stored: input::plain_float(&stored) });
        }
        Ok(())
    }

    /// Never a kind of SQLite's values.
    fn date(&self, _: &str) -> Result<(), Invalid> {
        Err(Invalid::NotDate)
    }

    /// Never a kind of SQLite's values.
    fn timestamp(&self, _: &TableColumn, _: bool, _: &str) -> Result<(), Invalid> {
        Err(Invalid::NotTimestamp)
    }

    /// `0x` and upper-case hexadecimal digits in pairs.
    fn bytes(&self, s: &str) -> Result<(), Invalid> {
        let hex = s.strip_prefix("0x").filter(|h| h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')));
        hex.is_some_and(|h| h.len() % 2 == 0).then_some(()).ok_or(Invalid::NotBytes { form: BytesForm::ZeroX })
    }

    /// Never a kind of SQLite's values.
    fn bits(&self, _: &TableColumn, _: &str) -> Result<(), Invalid> {
        Err(Invalid::NotBits { form: BitsForm::Digits })
    }

    /// Any text: the library keeps no length of a column's type.
    fn text(&self, _: &TableColumn, _: &str) -> Result<(), Invalid> {
        Ok(())
    }

    /// Anything: the library stores any value in a column that is not `STRICT`.
    fn other(&self, _: &TableColumn, _: &str) -> Result<(), Invalid> {
        Ok(())
    }

    /// Never a kind of SQLite's values.
    fn interval(&self, _: &TableColumn, _: &str) -> Result<(), Invalid> {
        Err(Invalid::NotTime)
    }
}

/// How SQLite's catalogue names what a result reads.
struct SqliteCatalogue;

impl CatalogueRules for SqliteCatalogue {
    /// By name: the library says the name of a result column's table.
    fn result_tables(&self) -> ResultTables {
        ResultTables::ByName
    }

    /// As written: a declared type is the text of the table's definition.
    fn short_type(&self, ty: &str) -> String {
        ty.to_string()
    }
}

/// How SQLite's DDL is shown: the file's own `CREATE` text.
struct SqliteDdl;

impl DdlRules for SqliteDdl {
    /// Its own: a `CREATE INDEX` is its own text (one SQLite made for a constraint has none: the
    /// driver answers with its table's).
    fn index_ddl(&self) -> DdlOfIndex {
        DdlOfIndex::Own
    }

    /// As read: SQLite has no modes that change how the text reads.
    fn to_console(&self) -> DdlToConsole {
        DdlToConsole::AsRead
    }
}

/// How SQLite orders and pages a table's rows.
struct SqliteSort;

impl SortRules for SqliteSort {
    /// Yes: NULL sorts as smaller than any value.
    fn nulls_low(&self) -> bool {
        true
    }

    fn nulls_key(&self, col: &str, dir: &str, n: Nulls) -> String {
        match n {
            Nulls::First => format!("{col} {dir} NULLS FIRST"),
            Nulls::Last => format!("{col} {dir} NULLS LAST"),
        }
    }

    fn typed_nulls(&self) -> bool {
        true
    }

    /// Any column whose name differs from it only in ASCII case.
    fn names(&self) -> NameMatch {
        NameMatch::AnyCase
    }

    /// There is no `OFFSET` without a `LIMIT`: a negative one stands for none.
    fn offset_alone(&self, offset: u64) -> String {
        format!(" LIMIT -1 OFFSET {offset}")
    }

    /// Always quoted: a bare name may be a keyword the library reads as one.
    fn name(&self, d: Dialect, name: &str) -> String {
        d.force_quote_ident(name)
    }

    /// The names of [`BARE_CALLS`].
    fn bare_call(&self, name: &str) -> bool {
        BARE_CALLS.iter().any(|c| c.eq_ignore_ascii_case(name))
    }
}

/// The words the library reads, written bare, as the value of the time of the statement rather
/// than as a column of that name.
const BARE_CALLS: [&str; 3] = ["CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP"];
