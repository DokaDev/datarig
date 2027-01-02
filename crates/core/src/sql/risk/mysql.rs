//! What a MySQL statement may do to a database, read from **its tokens** as datarig's MySQL lexer
//! reads them ([`crate::sql::lexer`], held to MySQL 8.0, 8.4 and 9.x's own client and server by its
//! tests), not from a parse tree: no SQL parser written in Rust reads MySQL as the server does, and
//! a second reading of the text that disagrees with the server's is how a write could pass for a
//! read. Whether each verdict matches the server is held to MySQL 8.0, 8.4 and 9.x by a test that
//! runs the statements on them (`tests/mysql_classify.rs`).
//!
//! **Allowlist, not denylist.** A statement is a read only when it has a form this module knows to
//! be one, and nothing in it is known to act otherwise:
//!
//! * a query (`SELECT`, `TABLE`, `VALUES`, `WITH … SELECT`, one in parentheses) without `INTO` and
//!   without a locking clause (`FOR UPDATE`, `FOR SHARE`, `LOCK IN SHARE MODE`: those are
//!   [`Class::Write`]s that change no rows, as on PostgreSQL); `SELECT … INTO @x` only sets the
//!   session's variables ([`Class::Session`], allowed on a read-only profile); `INTO
//!   OUTFILE`/`DUMPFILE` writes a file on the server ([`Danger::FileAccess`]);
//! * `SHOW`, `DESCRIBE`/`DESC`, `HELP`, `XA RECOVER`, `GET DIAGNOSTICS`, `DO` of built-ins, and
//!   `EXPLAIN` of a query. `EXPLAIN` of `INSERT`/`UPDATE`/`DELETE`/`REPLACE` runs nothing either,
//!   but MySQL refuses it in a read-only transaction, so it is a [`Class::Write`] that changes no
//!   rows. `EXPLAIN ANALYZE` runs the statement: its risk is the statement's, with
//!   [`Explain::Analyze`].
//!
//! A locking clause anywhere (in a subquery of a `SET`, a `SHOW … WHERE`, a `DO`) makes the
//! statement a [`Class::Write`]: MySQL's read-only mode lets `FOR SHARE` take row locks.
//!
//! **The sql mode.** A backslash in a string and a `"` read differently under
//! `NO_BACKSLASH_ESCAPES` and `ANSI_QUOTES`. The session's mode is the driver's to tell, but a
//! server's may differ from what the app was told, so a text with either is read in every mode that
//! reads it differently and the worse reading counts, unless that reading is one the server would
//! refuse as a syntax error (an unterminated string: no way the text runs). The driver must keep
//! the session's client character set UTF-8: another one (`gbk`, `sjis`) can read a byte of a
//! character as a quote or a backslash, which is why `SET NAMES` of one asks.
//!
//! A text with an executable comment (`/*! … */`, `/*!80023 … */`, and MariaDB's `/*M! … */`) is
//! never read: the server runs what is inside depending on its version, which the text does not
//! tell ([`Danger::ExecutableComment`]: it asks, and a read-only policy refuses it). Optimizer
//! hints (`/*+ … */`) are comments, except that a `SET_VAR` of a setting of [`RISKY_SETTINGS`] or
//! of read-only in one asks ([`Danger::Setting`]). A text whose form is not one of those this
//! module knows, or that the server would read otherwise than the lexer (an unterminated string or
//! comment, a client command such as `DELIMITER` or `\g`, a `?`, a parenthesis that does not close,
//! a write's keyword inside a query, …) is [`Danger::Unrecognized`]: it asks, and a read-only
//! policy refuses it. A text over [`super::MAX_BYTES`] or nested deeper than [`MAX_DEPTH`] parentheses is
//! [`Danger::TooComplex`]. Nothing here recurses with the text's nesting, and the work runs on a
//! thread of its own ([`super::THREAD`], as PostgreSQL's does), where a panic reads as
//! [`Danger::Unrecognized`].
//!
//! **Several statements.** Every statement of the text is read and the worst counts (the danger a
//! read-only policy refuses by itself is kept over another). `CREATE PROCEDURE`, `FUNCTION`,
//! `TRIGGER` and `EVENT` hold `;` in their body: the statement ends where the body does (one
//! statement, or a `BEGIN … END` block followed through `IF`, `CASE`, `LOOP`, `REPEAT` and
//! `WHILE`), and when that cannot be followed the whole text is the one statement (the driver sends
//! each statement alone, with the server's multi-statement mode off, so a text the server reads as
//! more than one fails as a whole). An event's body runs later on its own: a statement's danger is
//! the event's, and a block asks ([`Danger::Procedural`]).
//!
//! **What the server's read-only mode does not stop**, refused before a statement is sent: a call
//! of a built-in that reads a file of the server ([`SERVER_FILES`]) or takes a lock that outlives
//! the statement ([`SERVER_ACTIONS`]), statements that act on the whole server (`KILL`, `SET
//! GLOBAL`, `FLUSH`, `RESET`, `PURGE`, replication, `INSTALL`, `SHUTDOWN`, `XA`, …:
//! [`Danger::ServerCommand`]), locks that block other sessions (`LOCK TABLES`, `HANDLER`, `LOCK
//! INSTANCE`, `FLUSH … WITH READ LOCK`: [`Danger::Locks`]), `SET SESSION TRANSACTION READ WRITE`
//! and `transaction_read_only` turned off (`read_write`), `PREPARE` (its text is not read:
//! [`Danger::DynamicSql`]) and `EXECUTE` ([`Danger::UnknownPrepared`]; prepared statements are not
//! remembered on MySQL), and a call of any function that is not a built-in
//! ([`Risk::unchecked_call`]) unless the environment allows it (`read_only_functions`, matched by
//! [`Risk::stored_calls`]; never inside `EXPLAIN ANALYZE`): an unqualified name may be a loadable
//! function, code of the server's that a read-only transaction does not stop, and a stored function
//! (`db.f()` too) may take user locks, sleep or read what the text does not show; the server still
//! refuses the writes of one the environment allows. Only the built-ins of [`BUILTINS`] are
//! allowed, less [`SERVER_FILES`] and [`SERVER_ACTIONS`], less those only newer servers have
//! ([`NEWER_THAN_OLDEST`]), and on MariaDB less the functions it does not provide
//! ([`NOT_ON_MARIADB`]: it looks a call of one up as a stored function). A built-in counts only
//! written as the server reads one ([`MYSQL_TIGHT_CALLS`], [`MYSQL_WORD_CALLS`]).
//!
//! **Settings.** `SET` of a session variable on [`SAFE_SETTINGS`], of a user variable (`@x`), `SET
//! NAMES`/`CHARACTER SET` of a UTF-8 character set and `SET ROLE` are safe; `SET` of one on
//! [`RISKY_SETTINGS`] (turns a check of the server off, changes how the server reads the text or
//! writes the binary log) asks ([`Danger::Setting`]); `SET GLOBAL`/`PERSIST` asks
//! ([`Danger::ServerCommand`]); any other session variable is refused by a read-only policy. `SET
//! autocommit` is transaction control.
//!
//! **What a statement commits.** MySQL commits the open transaction before most statements that
//! change the schema or the server ([`Risk::implicit_commit`]: DDL other than of a temporary table,
//! accounts and privileges, `LOCK TABLES`, `START TRANSACTION`/`BEGIN`, `SET autocommit = 1`, table
//! maintenance, `FLUSH`, `RESET`, replication, plugins).
//!
//! **Known limits.** What a function that is not a built-in does cannot be proven from the text, so
//! the confirm does not ask about one (`SELECT db.delete_everything()` is a read to it, as on
//! PostgreSQL) and a read-only policy refuses it unless the environment allows it. Code the text
//! does not name is not seen at all: a view's query, a trigger, a generated column's expression, a
//! column's `DEFAULT` function, or a stored function a view calls; on a read-only profile the
//! server's `transaction_read_only` still refuses their writes, but not their user locks or sleeps.
//! A built-in that a later server version removes (`MD5`, `SHA1` on 9.x) is still read as one.
//! `SLEEP()` and `BENCHMARK()` only take time, as a long query does: they are reads. The hard
//! guarantee is a read-only profile: the driver keeps the session's `transaction_read_only` on, so
//! the server rejects any write, whatever runs it; the server still lets a `LOCK TABLES … READ`, a
//! `HANDLER`, a `SELECT … FOR SHARE`, `SET GLOBAL`, `KILL` and `FLUSH` through, which is why they
//! are refused here.
//!
//! "Effectively every row" ([`NoWhere`]) for `UPDATE` and `DELETE` (multi-table forms too): no
//! `WHERE` (a `LIMIT` alone does not count), a `WHERE` that is always true (`TRUE`, a number other
//! than 0, `NOT FALSE`, both sides of `=` or `<=>` the same, an `OR` with such an operand, an `AND`
//! of them; names compared whatever their quoting and case), a `WHERE` that names no column, or,
//! for a multi-table one, a `WHERE` and joins that name only other tables' columns
//! ([`NoWhere::OtherTables`]). `ALTER TABLE … ENGINE = BLACKHOLE` empties the table.

pub use super::mariadb::{
    MARIADB_CONSTRUCTORS, MARIADB_NEWER_THAN_OLDEST, MARIADB_TABLES, MARIADB_TIGHT_CALLS, MARIADB_WORD_CALLS,
    NOT_ON_MARIADB,
};
use super::repeat::NotRepeatable;
use super::session_set::{Owner, SessionSet, SetProblem};
use super::{Class, Danger, Explain, MAX_DEPTH, NoWhere, Risk, StoredCall, THREAD};
use crate::sql::dialect::{Dialect, DollarQuotes, MySqlMode};
use crate::sql::lexer::{Tok, is_space, lex_in};

/// The names of MySQL's built-in functions, upper case, one per line in byte order: every
/// function that MySQL 8.0, 8.4 or 9.x documents in its help tables (`mysql.help_topic` of the
/// function categories, not the loadable ones), without the operators. A test runs each on the
/// three servers: none is unknown to all of them.
pub const BUILTINS: &str = include_str!("mysql_builtins.txt");

/// Whether `name` (upper case) is a built-in function in [`BUILTINS`].
pub fn builtin(name: &str) -> bool {
    static SORTED: std::sync::OnceLock<Vec<&str>> = std::sync::OnceLock::new();
    SORTED.get_or_init(|| BUILTINS.lines().collect()).binary_search(&name).is_ok()
}

/// The names of [`BUILTINS`] that MySQL added after the oldest version the driver connects to
/// (9.0): an older server looks an unqualified call of one up as a stored function of the
/// current database, and which version a session is on is not known here, so they are no
/// built-ins to the read check on any server (as a function that is not a built-in).
pub const NEWER_THAN_OLDEST: &[&str] = &["STRING_TO_VECTOR", "VECTOR_DIM", "VECTOR_TO_STRING"];

/// Whether `name` (upper case) is a built-in function of the server `judge` judges for,
/// whatever its arguments: in [`BUILTINS`], not in [`NEWER_THAN_OLDEST`], and not one its
/// engine does not have ([`FamilyTables`]: on MariaDB [`NOT_ON_MARIADB`]). A call of one of
/// [`MARIADB_CONSTRUCTORS`] may be one there too, by its arguments ([`Call`]).
pub fn builtin_in(name: &str, judge: Judge) -> bool {
    judge.tables().all(|t| builtin_on(name, t))
}

/// [`builtin_in`] on the engine of lists `t`.
fn builtin_on(name: &str, t: &FamilyTables) -> bool {
    builtin(name) && !NEWER_THAN_OLDEST.contains(&name) && !t.not_builtin.lines().any(|n| n == name)
}

/// MySQL's built-ins whose name its grammar reads as the function's only when `(` follows it
/// right away, upper case, sorted (the manual's "Function Name Parsing and Resolution", 8.0 to
/// 9.x). With a blank or a comment before the `(`, or quoted (`` `NOW`() ``), the name is a
/// stored function's of the current database, unless the session has `IGNORE_SPACE`
/// ([`MySqlMode::ignore_space`]), which lets blanks (not comments) through. A test runs each on the server.
pub const MYSQL_TIGHT_CALLS: &[&str] = &[
    "ADDDATE",
    "BIT_AND",
    "BIT_OR",
    "BIT_XOR",
    "CAST",
    "COUNT",
    "CURDATE",
    "CURTIME",
    "DATE_ADD",
    "DATE_SUB",
    "EXTRACT",
    "GROUP_CONCAT",
    "JSON_ARRAYAGG",
    "JSON_OBJECTAGG",
    "MAX",
    "MID",
    "MIN",
    "NOW",
    "POSITION",
    "SESSION_USER",
    "STD",
    "STDDEV",
    "STDDEV_POP",
    "STDDEV_SAMP",
    "ST_COLLECT",
    "SUBDATE",
    "SUBSTR",
    "SUBSTRING",
    "SUM",
    "SYSDATE",
    "SYSTEM_USER",
    "TRIM",
    "VARIANCE",
    "VAR_POP",
    "VAR_SAMP",
];

/// MySQL's other built-ins that its grammar reads by their name as a word: quoted
/// (`` `DATABASE`() ``), the name is a stored function's of the current database. Upper case,
/// sorted. A test runs each on the server.
pub const MYSQL_WORD_CALLS: &[&str] = &[
    "ASCII",
    "AVG",
    "CHAR",
    "CHARSET",
    "COALESCE",
    "COLLATION",
    "CONVERT",
    "CUME_DIST",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "DATABASE",
    "DATE",
    "DAY",
    "DEFAULT",
    "DENSE_RANK",
    "FIRST_VALUE",
    "FORMAT",
    "GEOMCOLLECTION",
    "GEOMETRYCOLLECTION",
    "GET_FORMAT",
    "GROUPING",
    "HOUR",
    "IF",
    "INSERT",
    "INTERVAL",
    "JSON_TABLE",
    "JSON_VALUE",
    "LAG",
    "LAST_VALUE",
    "LEAD",
    "LEFT",
    "LINESTRING",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "MICROSECOND",
    "MINUTE",
    "MOD",
    "MONTH",
    "MULTILINESTRING",
    "MULTIPOINT",
    "MULTIPOLYGON",
    "NTH_VALUE",
    "NTILE",
    "PERCENT_RANK",
    "POINT",
    "POLYGON",
    "QUARTER",
    "RANK",
    "REPEAT",
    "REPLACE",
    "RIGHT",
    "ROW_COUNT",
    "ROW_NUMBER",
    "SCHEMA",
    "SECOND",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMPADD",
    "TIMESTAMPDIFF",
    "TRUNCATE",
    "USER",
    "UTC_DATE",
    "UTC_TIME",
    "UTC_TIMESTAMP",
    "VALUES",
    "WEEK",
    "WEIGHT_STRING",
    "YEAR",
];

/// Whether `name` (upper case) is a built-in of the server `judge` judges for whose name must
/// be followed by `(` right away ([`MYSQL_TIGHT_CALLS`], [`MARIADB_TIGHT_CALLS`]).
pub fn tight_call(name: &str, judge: Judge) -> bool {
    judge.tables().any(|t| t.tight_calls.contains(&name))
}

/// Whether `name` (upper case) is a built-in of the server `judge` judges for whose name must
/// not be quoted: one of [`tight_call`], or of [`MYSQL_WORD_CALLS`] (or
/// [`MARIADB_WORD_CALLS`]).
fn word_call(name: &str, judge: Judge) -> bool {
    tight_call(name, judge) || judge.tables().any(|t| t.word_calls.contains(&name))
}

/// One engine's lists of the calls it reads: which built-ins it has and how a call of one must
/// be written to be read as the built-in's.
#[derive(Debug, PartialEq, Eq)]
pub struct FamilyTables {
    /// The names of [`BUILTINS`] the engine has no function of its own of, one per line.
    pub(super) not_builtin: &'static str,
    /// The engine's built-ins of `not_builtin` it reads by their number of arguments (the
    /// fewest and the most): a call with another number is a stored function's.
    pub(super) constructors: &'static [(&'static str, usize, usize)],
    /// The built-ins whose name must be followed by `(` right away.
    pub(super) tight_calls: &'static [&'static str],
    /// The built-ins whose name must not be quoted, besides `tight_calls`.
    pub(super) word_calls: &'static [&'static str],
    /// Words of [`NOT_CALLS`] the engine does not reserve: written before `(`, they name a
    /// function there.
    pub(super) unreserved_not_calls: &'static [&'static str],
    /// `JSON_TABLE` is the table function only with its `COLUMNS` clause: without it, the name
    /// is a stored function's.
    pub(super) json_table_needs_columns: bool,
    /// The engine has sequences: `NEXT VALUE FOR`, `NEXTVAL(…)`, `SETVAL(…)` and `s.nextval`
    /// advance one, so a statement with one is a change ([`advances_sequence`]).
    pub(super) sequences: bool,
}

/// MySQL's lists.
pub static MYSQL_TABLES: FamilyTables = FamilyTables {
    not_builtin: "",
    constructors: &[],
    tight_calls: MYSQL_TIGHT_CALLS,
    word_calls: MYSQL_WORD_CALLS,
    unreserved_not_calls: &[],
    json_table_needs_columns: false,
    sequences: false,
};

static ON_MYSQL: [&FamilyTables; 1] = [&MYSQL_TABLES];
static ON_MARIADB: [&FamilyTables; 1] = [&MARIADB_TABLES];
static ON_MYSQL_AND_MARIADB: [&FamilyTables; 2] = [&MYSQL_TABLES, &MARIADB_TABLES];
static ON_MARIADB_AND_MYSQL: [&FamilyTables; 2] = [&MARIADB_TABLES, &MYSQL_TABLES];

/// How a MySQL-family session's text is judged: read in its sql mode `mode`, its calls read with
/// the lists of the engines it judges for ([`FamilyTables`]): its own engine's, and with
/// [`Judge::with_sibling`] the other engine's too. Every function of this module that judges
/// text takes one, and on two engines judges on each and keeps the stricter result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Judge {
    /// The sql mode its text is read in.
    pub mode: MySqlMode,
    on: &'static [&'static FamilyTables],
}

impl Judge {
    /// A MySQL session's, in sql mode `mode`.
    pub const fn mysql(mode: MySqlMode) -> Self {
        Judge { mode, on: &ON_MYSQL }
    }

    /// A MariaDB session's, in sql mode `mode`.
    pub const fn mariadb(mode: MySqlMode) -> Self {
        Judge { mode, on: &ON_MARIADB }
    }

    /// The judge of text in dialect `d`: its engine's, in its sql mode; `None` for a dialect
    /// that is not of the family.
    pub fn of(d: Dialect) -> Option<Self> {
        match d {
            Dialect::MySql(mode) => Some(Self::mysql(mode)),
            Dialect::MariaDb(mode) => Some(Self::mariadb(mode)),
            Dialect::Postgres | Dialect::Sqlite | Dialect::Mssql => None,
        }
    }

    /// The same judge on MySQL's lists alone, in its sql mode: they name no sequence function
    /// (MariaDB's `NEXTVAL`, `SETVAL`), so what a statement is there leaves its sequence calls
    /// aside.
    pub fn without_sequences(self) -> Self {
        Self::mysql(self.mode)
    }

    /// The same judge on its own engine's lists and on the other engine's of the family: for a
    /// session whose server's reports name both engines.
    pub fn with_sibling(self) -> Self {
        let own_is_mysql = self.on.first().is_some_and(|t| std::ptr::eq(*t, &MYSQL_TABLES));
        Judge { on: if own_is_mysql { &ON_MYSQL_AND_MARIADB } else { &ON_MARIADB_AND_MYSQL }, ..self }
    }

    /// The same judge on the engines `judged` says: its own, or with its sibling.
    pub fn judged(self, judged: Judged) -> Self {
        match judged {
            Judged::Own => self,
            Judged::WithSibling => self.with_sibling(),
        }
    }

    /// The lists it reads calls with. Where they answer differently, the answer that refuses
    /// more counts.
    fn tables(self) -> impl Iterator<Item = &'static FamilyTables> {
        self.on.iter().copied()
    }

    /// One judge per engine it judges for, its own engine's first, each in its sql mode.
    fn engines(self) -> impl Iterator<Item = Judge> {
        self.on.iter().map(move |t| Judge { mode: self.mode, on: std::slice::from_ref(t) })
    }
}

/// Which engines' lists judge a session's text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Judged {
    /// The engine the session's dialect names.
    #[default]
    Own,
    /// That engine and the other of the family: the server's greeting names one and its
    /// `VERSION()` line the other, so either may be the one that runs the text. Each check
    /// runs on both, and the stricter result counts.
    WithSibling,
}

/// Built-ins that read a file of the server.
pub const SERVER_FILES: &[&str] = &["LOAD_FILE"];

/// Built-ins that take or drop a lock that outlives the statement and the transaction (a user
/// lock blocks another session's `GET_LOCK` of the name until it is released).
pub const SERVER_ACTIONS: &[&str] = &["GET_LOCK", "RELEASE_ALL_LOCKS", "RELEASE_LOCK"];

/// Built-ins whose result changes from call to call, or that act or wait when called: a query
/// that calls one is not run again for the next page. `NOW()` and the like are the same
/// throughout a statement and are allowed, as PostgreSQL's stable functions are.
pub const VOLATILE: &[&str] = &[
    "ANY_VALUE",
    "BENCHMARK",
    "FOUND_ROWS",
    "GET_LOCK",
    "IS_FREE_LOCK",
    "IS_USED_LOCK",
    "LAST_INSERT_ID",
    "LOAD_FILE",
    "MASTER_POS_WAIT",
    "RAND",
    "RANDOM_BYTES",
    "RELEASE_ALL_LOCKS",
    "RELEASE_LOCK",
    "ROW_COUNT",
    "SLEEP",
    "SOURCE_POS_WAIT",
    "SYSDATE",
    "UUID",
    "UUID_SHORT",
    "WAIT_FOR_EXECUTED_GTID_SET",
    "WAIT_UNTIL_SQL_THREAD_AFTER_GTIDS",
];

/// Session variables a read-only policy lets a session change: none of them can turn read-only
/// off, write anything, change how the server reads the text the app sends, or let a statement
/// take more of the server's memory than its defaults (buffer and result sizes, recursion and
/// planning depth, join size and idle timeouts are not here). How long a statement waits for a
/// lock or may run is: a wait limit writes nothing and only bounds this session's own waits.
/// Lower case.
pub const SAFE_SETTINGS: &[&str] = &[
    "big_tables",
    "character_set_connection",
    "character_set_results",
    "collation_connection",
    "default_week_format",
    "div_precision_increment",
    "end_markers_in_json",
    "explain_format",
    "explain_json_format_version",
    "information_schema_stats_expiry",
    "innodb_lock_wait_timeout",
    "lc_messages",
    "lc_time_names",
    "lock_wait_timeout",
    "max_error_count",
    "max_execution_time",
    "net_read_timeout",
    "net_write_timeout",
    "optimizer_switch",
    "optimizer_trace",
    "optimizer_trace_features",
    "optimizer_trace_limit",
    "optimizer_trace_offset",
    "profiling",
    "profiling_history_size",
    "sql_buffer_result",
    "sql_notes",
    "sql_quote_show_create",
    "sql_select_limit",
    "sql_warnings",
    "time_zone",
    "transaction_isolation",
    "tx_isolation",
    "windowing_use_high_precision",
];

/// Session variables whose change asks ([`Danger::Setting`]): they turn a check of the server
/// off (`foreign_key_checks`, `unique_checks`, `sql_safe_updates`), change how the server reads
/// the text the app sends or what it returns (`sql_mode`, `character_set_client`,
/// `resultset_metadata`, the session trackers the driver reads), or what reaches the binary log
/// and the replicas (`sql_log_bin`, `binlog_format`, `gtid_next`, …). Lower case.
pub const RISKY_SETTINGS: &[&str] = &[
    "binlog_format",
    "binlog_row_image",
    "binlog_row_value_options",
    "character_set_client",
    "foreign_key_checks",
    "gtid_next",
    "insert_id",
    "last_insert_id",
    "pseudo_replica_mode",
    "pseudo_slave_mode",
    "pseudo_thread_id",
    "resultset_metadata",
    "session_track_gtids",
    "session_track_schema",
    "session_track_state_change",
    "session_track_system_variables",
    "session_track_transaction_info",
    "sql_log_bin",
    "sql_log_off",
    "sql_mode",
    "sql_safe_updates",
    "unique_checks",
];

/// The settings that make the session's transactions read-only.
const READ_ONLY_SETTINGS: &[&str] = &["transaction_read_only", "tx_read_only"];

/// The character sets a session may switch its client to: they read the bytes of the text the
/// app sends (UTF-8) as the lexer does. Another one (`gbk`, `sjis`, …) can read a byte of a
/// character as a quote or a backslash.
const CLIENT_CHARSETS: &[&str] = &["utf8", "utf8mb3", "utf8mb4"];

/// The client character sets in which the server reads the text the app sends (UTF-8) as the
/// lexer does: UTF-8 itself. Text in any other set is not read byte for byte as UTF-8 is.
const READ_AS_LEXED: &[&str] = &["utf8", "utf8mb3", "utf8mb4"];

/// Whether a session whose client character set is `name` (as the server reports it, in any
/// case) reads its text as the lexer does ([`READ_AS_LEXED`]). Any other name, one not known
/// among them, does not.
pub fn reads_as_lexed(name: &str) -> bool {
    READ_AS_LEXED.iter().any(|cs| cs.eq_ignore_ascii_case(name.trim()))
}

/// Words that open a statement's write, or other non-read, inside a text that is otherwise a
/// read: a query, `SHOW`, `SET`, … in which one appears is not one this module knows. Reserved
/// words only, so none is a bare name.
const WRITE_WORDS: &[&str] = &[
    "ALTER", "CALL", "CREATE", "DELETE", "DROP", "GRANT", "INSERT", "KILL", "LOAD", "LOCK", "OPTIMIZE", "PURGE",
    "RENAME", "REPLACE", "REVOKE", "UNLOCK", "UPDATE",
];

/// Reserved words written before `(` that do not call a function: syntax, and the types of
/// `CAST`, `CONVERT` and column definitions. A reserved word written bare is never a function's
/// name; a non-reserved one before `(` is read as a call unless its place says otherwise
/// ([`syntax_before_paren`]).
const NOT_CALLS: &[&str] = &[
    "ALL",
    "ANALYZE",
    "AND",
    "AS",
    "BETWEEN",
    "BIGINT",
    "BINARY",
    "BLOB",
    "BY",
    "CASE",
    "CHECK",
    "CONSTRAINT",
    "DEC",
    "DECIMAL",
    "DISTINCT",
    "DIV",
    "DOUBLE",
    "ELSE",
    "EXCEPT",
    "EXISTS",
    "FLOAT",
    "FOREIGN",
    "FROM",
    "FULLTEXT",
    "HAVING",
    "IN",
    "INDEX",
    "INT",
    "INTEGER",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "KEY",
    "KEYS",
    "LATERAL",
    "LIKE",
    "LIMIT",
    "LONGBLOB",
    "LONGTEXT",
    "MATCH",
    "MEDIUMBLOB",
    "MEDIUMINT",
    "MEDIUMTEXT",
    "NOT",
    "NUMERIC",
    "OF",
    "ON",
    "OR",
    "OVER",
    "PARTITION",
    "PRIMARY",
    "RANGE",
    "REAL",
    "REFERENCES",
    "REGEXP",
    "RETURN",
    "RLIKE",
    "ROW",
    "SELECT",
    "SET",
    "SMALLINT",
    "SPATIAL",
    "TABLE",
    "THEN",
    "TINYBLOB",
    "TINYINT",
    "TINYTEXT",
    "UNION",
    "UNIQUE",
    "UNSIGNED",
    "USING",
    "VALUES",
    "VARBINARY",
    "VARCHAR",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
    "XOR",
];

/// Words after which a name followed by `(` is a table or an index, not a function: its column
/// list follows.
const BEFORE_COLUMN_LIST: &[&str] =
    &["AS", "IGNORE", "INDEX", "INSERT", "INTO", "KEY", "REFERENCES", "REPLACE", "TABLE", "VIEW"];

/// Words of a condition that are not columns: operators, constants, the units of `INTERVAL` and
/// the functions written without parentheses.
const NOT_COLUMNS: &[&str] = &[
    "ALL",
    "AND",
    "ANY",
    "AS",
    "BETWEEN",
    "BINARY",
    "CASE",
    "COLLATE",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "DISTINCT",
    "DIV",
    "DUAL",
    "ELSE",
    "END",
    "ESCAPE",
    "EXISTS",
    "FALSE",
    "FROM",
    "IN",
    "INTERVAL",
    "IS",
    "LIKE",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "MOD",
    "NOT",
    "NULL",
    "OR",
    "REGEXP",
    "RLIKE",
    "SELECT",
    "SOME",
    "SOUNDS",
    "THEN",
    "TRUE",
    "UNKNOWN",
    "UNION",
    "UTC_DATE",
    "UTC_TIME",
    "UTC_TIMESTAMP",
    "WHEN",
    "WHERE",
    "XOR",
];

/// The units of `INTERVAL`, which are not columns after one.
const UNITS: &[&str] = &[
    "DAY",
    "DAY_HOUR",
    "DAY_MICROSECOND",
    "DAY_MINUTE",
    "DAY_SECOND",
    "HOUR",
    "HOUR_MICROSECOND",
    "HOUR_MINUTE",
    "HOUR_SECOND",
    "MICROSECOND",
    "MINUTE",
    "MINUTE_MICROSECOND",
    "MINUTE_SECOND",
    "MONTH",
    "QUARTER",
    "SECOND",
    "SECOND_MICROSECOND",
    "WEEK",
    "YEAR",
    "YEAR_MONTH",
];

/// A token of a statement that is not a blank or a comment.
#[derive(Clone, Debug)]
struct W<'a> {
    kind: Tok,
    text: &'a str,
    /// A word (a name or a keyword, not quoted) in upper case; empty for any other token.
    up: String,
    /// The parentheses open around it (a parenthesis is at the depth outside it).
    depth: usize,
    /// A parenthesis: how far its mate is (`+` for an opening one, `-` for a closing one); 0
    /// for any other token.
    mate: isize,
    /// What is between it and the token before it.
    gap: Gap,
}

/// What is between two tokens of a statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gap {
    /// Nothing.
    None,
    /// Blanks only.
    Blank,
    /// A comment, with blanks or not.
    Comment,
}

impl W<'_> {
    fn is(&self, word: &str) -> bool {
        self.up == word
    }

    fn is_word(&self) -> bool {
        !self.up.is_empty()
    }

    /// A name: a word or a quoted name.
    fn is_name(&self) -> bool {
        self.is_word() || self.kind == Tok::QuotedIdent
    }

    fn is_op(&self, op: &str) -> bool {
        self.kind == Tok::Op && self.text == op
    }
}

/// A call of a function in the text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Call {
    /// Its name, upper case, without quotes.
    name: String,
    /// Its name as the text writes it, with its database if any (`db.f`, `` `F` ``).
    written: String,
    /// Its names without their quotes, as written (`["db", "f"]`, `["F"]`).
    names: Vec<String>,
    /// Written with its database (`db.f()`): a stored function.
    qualified: bool,
    /// How many arguments it is given (`None`: not known).
    args: Option<usize>,
    /// Its name is quoted (`` `f` ``, `"f"` under `ANSI_QUOTES`).
    quoted: bool,
    /// What is between its name and its `(`.
    gap: Gap,
    /// A `JSON_TABLE` call with a `COLUMNS` clause: the table function, which MariaDB's grammar
    /// reads only so (anywhere else its name is a stored function's there).
    columns: bool,
}

impl Call {
    /// Written so that the server looks its name up as a function's of a database (a stored
    /// one) or a loadable one, whatever the name: with its database (`db.f()`), or a built-in
    /// that the grammar reads itself written otherwise than it reads one: quoted
    /// (`` `NOW`() ``), or with a blank or a comment before its `(` ([`tight_call`]; blanks
    /// only, never a comment, are fine when the session has `IGNORE_SPACE`); and on MariaDB a
    /// `JSON_TABLE` without its `COLUMNS` clause (its grammar reads the table function only).
    fn looked_up(&self, judge: Judge) -> bool {
        let gap = match self.gap {
            Gap::None => false,
            Gap::Blank => !judge.mode.ignore_space,
            Gap::Comment => true,
        };
        self.qualified
            || (self.quoted && word_call(&self.name, judge))
            || (self.name == "JSON_TABLE" && !self.columns && judge.tables().any(|t| t.json_table_needs_columns))
            || (gap && tight_call(&self.name, judge))
    }

    /// A built-in function of the server `judge` judges for ([`builtin_in`]), or on MariaDB
    /// one of [`MARIADB_CONSTRUCTORS`] given a number of arguments its grammar reads it with,
    /// written as the server reads a built-in ([`Call::looked_up`]).
    fn builtin(&self, judge: Judge) -> bool {
        let constructor = |t: &FamilyTables| {
            t.constructors.iter().any(|&(name, fewest, most)| {
                name == self.name && self.args.is_some_and(|n| (fewest..=most).contains(&n))
            })
        };
        !self.looked_up(judge) && judge.tables().all(|t| builtin_on(&self.name, t) || constructor(t))
    }
}

/// Why a text is not read into statements.
enum Unread {
    /// The server would refuse it as a syntax error before running anything: an unterminated
    /// string, quoted name or comment, a parenthesis that does not close, a `;` inside one.
    Syntax,
    /// Its risk is known without reading its statements (an executable comment, a client
    /// command, a text over the caps, …).
    Risk(Box<Risk>),
}

/// The risk of MySQL text `sql`, judged by `judge` (in its sql mode): one statement, or several separated
/// by `;` (their worst). A text with a backslash or a `"` is also read as a session in the other
/// modes would read it ([`readings`]), and the worse reading counts, unless that reading is
/// one the server would refuse as a syntax error. It runs on a thread of its own ([`THREAD`]),
/// as PostgreSQL's does: a panic there reads as [`Danger::Unrecognized`].
pub fn classify(sql: &str, judge: Judge) -> Risk {
    if judge.mode.foreign_charset {
        return Risk::danger(Class::Unknown, Danger::ClientCharset);
    }
    guarded(unrecognized, || {
        let mut modes = readings(sql, judge).into_iter();
        let first = modes.next().and_then(|m| classify_as(sql, m)).unwrap_or_else(unrecognized);
        modes.filter_map(|m| classify_as(sql, m)).fold(first, worse)
    })
}

/// The readings of `sql`: each sql mode to read it in, its mode first, then the others that read
/// it differently ([`other_readings`]), each on every engine `judge` judges for (one judge per
/// engine, [`Judge::engines`]). The session's mode is the driver's to keep current, and a
/// server's default may differ from what the app was told.
fn readings(sql: &str, judge: Judge) -> Vec<Judge> {
    let mut modes = vec![judge.mode];
    modes.extend(other_readings(sql, judge.mode));
    modes.into_iter().flat_map(|mode| Judge { mode, ..judge }.engines()).collect()
}

/// The sql modes other than `mode` that read MySQL text `sql` differently: a backslash in it
/// reads otherwise under `NO_BACKSLASH_ESCAPES`, a `"` under `ANSI_QUOTES`, and a `$` where the
/// server reads dollar quotes (which the driver tells from the server's version, and a proxy
/// may report another); each such setting flipped, and every combination of them.
pub(crate) fn other_readings(sql: &str, mode: MySqlMode) -> Vec<MySqlMode> {
    let (backslash, quote, dollar) = (sql.contains('\\'), sql.contains('"'), sql.contains('$'));
    let mut out: Vec<MySqlMode> = vec![mode];
    for (on, flip) in [
        (
            backslash,
            (|m: MySqlMode| MySqlMode { no_backslash_escapes: !m.no_backslash_escapes, ..m })
                as fn(MySqlMode) -> MySqlMode,
        ),
        (quote, |m: MySqlMode| MySqlMode { ansi_quotes: !m.ansi_quotes, ..m }),
        (dollar, |m: MySqlMode| {
            // Not known: lexed as not read, so the other reading is the one that reads them.
            let dollar_quotes = match m.dollar_quotes {
                DollarQuotes::NotRead | DollarQuotes::NotKnown => DollarQuotes::Read,
                DollarQuotes::Read => DollarQuotes::NotRead,
            };
            MySqlMode { dollar_quotes, ..m }
        }),
    ] {
        if on {
            let flipped: Vec<MySqlMode> = out.iter().map(|&m| flip(m)).collect();
            out.extend(flipped);
        }
    }
    out.remove(0);
    out
}

/// `f` on a thread of its own named [`THREAD`]; `fallback` when it panics or the thread cannot
/// start.
fn guarded<T: Send>(fallback: impl FnOnce() -> T, f: impl FnOnce() -> T + Send) -> T {
    let run = std::thread::scope(|scope| {
        let worker = std::thread::Builder::new().name(THREAD.to_string()).stack_size(8 << 20);
        // A statement of datarig's own may be longer there too.
        let longest = super::LONGEST.get();
        let f = move || {
            super::LONGEST.set(longest);
            f()
        };
        worker.spawn_scoped(scope, f).ok().and_then(|h| h.join().ok())
    });
    run.unwrap_or_else(fallback)
}

/// [`classify`] in one sql mode; `None` when the server in that mode would refuse the text as a
/// syntax error ([`Unread::Syntax`]: no way it runs so).
fn classify_as(sql: &str, judge: Judge) -> Option<Risk> {
    match statements(sql, judge) {
        Ok((stmts, hint)) => {
            let risk =
                stmts.iter().map(|ws| statement(ws, judge)).reduce(worse).unwrap_or_else(|| Risk::of(Class::Unknown));
            Some(if hint { worse(risk, Risk::danger(Class::Read, Danger::Setting)) } else { risk })
        }
        Err(Unread::Syntax) => None,
        Err(Unread::Risk(risk)) => Some(*risk),
    }
}

/// The statements of `sql` (their tokens), and whether an optimizer hint of it sets a risky
/// setting ([`words`]); or why the text is not read.
fn statements(sql: &str, judge: Judge) -> Result<(Vec<Vec<W<'_>>>, bool), Unread> {
    let (mut ws, hint) = words(sql, judge)?;
    let mut out = Vec::new();
    if starts_compound(&ws) {
        match routine_end(&ws) {
            RoutineEnd::At(end) => {
                let rest = ws.split_off(end);
                out.push(ws);
                ws = rest;
            }
            RoutineEnd::Whole => return Ok((vec![ws], hint)),
            // What follows its body may be other statements, which are not read.
            RoutineEnd::Lost => return Err(Unread::Risk(Box::new(ddl(Some(Danger::Unrecognized))))),
        }
    }
    let mut cur = Vec::new();
    for w in ws {
        if w.kind == Tok::Semi {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(w);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Ok((out, hint))
}

/// The functions MySQL text `sql` calls when read by `judge` (every statement of it):
/// each name in upper case without quotes, and whether the server looks it up as a stored or
/// loadable function's whatever the name (written with its database, or a built-in's name
/// written otherwise than the server reads a built-in: see [`Call::looked_up`]). `None` when
/// the text is not read in that mode (see [`Unread`]).
/// Each name comes once, looked up when any call of it is, on any engine `judge` judges for.
pub(crate) fn called(sql: &str, judge: Judge) -> Option<Vec<(String, bool)>> {
    if judge.mode.foreign_charset {
        return None;
    }
    let (stmts, _) = statements(sql, judge).ok()?;
    let mut out: Vec<(String, bool)> = Vec::new();
    for j in judge.engines() {
        for c in stmts.iter().flat_map(|ws| calls(ws, j)) {
            let looked_up = c.looked_up(j);
            match out.iter_mut().find(|(name, _)| *name == c.name) {
                Some((_, before)) => *before |= looked_up,
                None => out.push((c.name, looked_up)),
            }
        }
    }
    Some(out)
}

/// The worse of two risks ([`Risk::merge`]), keeping the danger a read-only policy refuses by
/// itself when only one of them has such a danger (the merge keeps the first one).
fn worse(a: Risk, b: Risk) -> Risk {
    let blocks = |d: Danger| Risk::danger(Class::Read, d).read_only().is_err();
    let danger = match (a.danger, b.danger) {
        (Some(x), Some(y)) if !blocks(x) && blocks(y) => Some(y),
        (x, y) => x.or(y),
    };
    Risk { danger, ..a.merge(b) }
}

fn unrecognized() -> Risk {
    Risk::danger(Class::Unknown, Danger::Unrecognized)
}

/// The tokens of `sql` that are not blanks or comments, and whether an optimizer hint sets a
/// setting of [`RISKY_SETTINGS`] or turns read-only off for its statement (`/*+
/// SET_VAR(foreign_key_checks = 0) */`); or the risk of a text that is not read (see the module
/// docs).
fn words(sql: &str, judge: Judge) -> Result<(Vec<W<'_>>, bool), Unread> {
    let not_read = |risk: Risk| Err(Unread::Risk(Box::new(risk)));
    if super::too_long(sql) {
        return not_read(Risk::danger(Class::Unknown, Danger::TooComplex));
    }
    let backslash = !judge.mode.no_backslash_escapes;
    let mut out: Vec<W> = Vec::new();
    let mut depth = 0usize;
    let mut open: Vec<usize> = Vec::new();
    let mut hint = false;
    let mut gap = Gap::None;
    for t in lex_in(sql, Dialect::MySql(judge.mode)) {
        let text = t.text(sql);
        match t.kind {
            Tok::ExecComment => return not_read(Risk::danger(Class::Unknown, Danger::ExecutableComment)),
            Tok::BlockComment if text.starts_with("/*M!") => {
                return not_read(Risk::danger(Class::Unknown, Danger::ExecutableComment));
            }
            Tok::BlockComment if text.len() < 4 || !text.ends_with("*/") => return Err(Unread::Syntax),
            Tok::Directive | Tok::Param => return not_read(unrecognized()),
            // The server reads no escape in a quoted name, nor in a hex or bit string, where the
            // lexer (as the client) reads one: where such a token ends is not known.
            Tok::QuotedIdent | Tok::Str
                if backslash
                    && text.contains('\\')
                    && ((t.kind == Tok::QuotedIdent && text.starts_with('"'))
                        || (t.kind == Tok::Str && text.starts_with(['x', 'X', 'b', 'B']))) =>
            {
                return not_read(unrecognized());
            }
            Tok::Str | Tok::QuotedIdent | Tok::Variable if !closed(text, t.kind, backslash) => {
                return Err(Unread::Syntax);
            }
            Tok::BlockComment => {
                hint |= text.starts_with("/*+") && sets_risky(text);
                gap = Gap::Comment;
                continue;
            }
            Tok::LineComment => {
                gap = Gap::Comment;
                continue;
            }
            // A backslash outside strings: the server reads only `\N` (NULL); a client command
            // (`\g`, `\G`) or a backslash at a line's end is a syntax error there.
            _ if text.starts_with('\\') && text != "\\N" => return Err(Unread::Syntax),
            _ if text == "\\N" || text.chars().any(|c| c.is_control() && !is_space(c)) => {
                // `\N`, or a control character: not read.
                if t.kind != Tok::Str && t.kind != Tok::QuotedIdent {
                    return not_read(unrecognized());
                }
            }
            _ => {}
        }
        if t.kind == Tok::Whitespace {
            if gap == Gap::None {
                gap = Gap::Blank;
            }
            continue;
        }
        if t.kind == Tok::Variable && text.contains('\\') {
            return not_read(unrecognized());
        }
        let at = match t.kind {
            Tok::LParen => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return not_read(Risk::danger(Class::Unknown, Danger::TooComplex));
                }
                depth - 1
            }
            Tok::RParen => {
                depth = depth.checked_sub(1).ok_or(Unread::Syntax)?;
                depth
            }
            Tok::Semi if depth > 0 => return Err(Unread::Syntax),
            _ => depth,
        };
        let up = if matches!(t.kind, Tok::Ident | Tok::Keyword) { text.to_ascii_uppercase() } else { String::new() };
        let here = out.len();
        let mut mate = 0;
        if t.kind == Tok::LParen {
            open.push(here);
        } else if t.kind == Tok::RParen {
            let o = open.pop().ok_or(Unread::Syntax)?;
            mate = o as isize - here as isize;
            out[o].mate = -mate;
        }
        out.push(W { kind: t.kind, text, up, depth: at, mate, gap });
        gap = Gap::None;
    }
    if depth != 0 {
        return Err(Unread::Syntax);
    }
    Ok((out, hint))
}

/// Whether optimizer hint `text` has a `SET_VAR` of a setting of [`RISKY_SETTINGS`] or
/// [`READ_ONLY_SETTINGS`], or of a setting whose name is not a plain word.
fn sets_risky(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.match_indices("set_var").any(|(at, _)| {
        let rest = lower[at + "set_var".len()..].trim_start();
        let Some(rest) = rest.strip_prefix('(') else { return false };
        let name: String = rest.trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        // A name written otherwise (quoted: `` SET_VAR(`sql_mode` = '') ``) is not read: it
        // counts as risky.
        name.is_empty() || RISKY_SETTINGS.contains(&name.as_str()) || READ_ONLY_SETTINGS.contains(&name.as_str())
    })
}

/// Whether quoted token `text` (a string, a quoted name, a quoted variable name) ends with its
/// closing quote, as the lexer reads it (an unterminated one runs to the end of the text).
fn closed(text: &str, kind: Tok, backslash: bool) -> bool {
    let body = match kind {
        Tok::Variable => text.trim_start_matches('@'),
        Tok::Str if text.starts_with('$') => {
            let Some(end) = text[1..].find('$') else { return false };
            let tag = &text[..end + 2];
            return text.len() >= 2 * tag.len() && text.ends_with(tag);
        }
        Tok::Str => &text[text.find(['\'', '"']).unwrap_or(0)..],
        _ => text,
    };
    let Some(q @ ('\'' | '"' | '`')) = body.chars().next() else { return kind != Tok::Str && kind != Tok::QuotedIdent };
    let escapes = backslash && q != '`';
    let mut chars = body[1..].char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if escapes && c == '\\' {
            if chars.next().is_none() {
                return false;
            }
        } else if c == q {
            if chars.peek().is_some_and(|&(_, n)| n == q) {
                chars.next();
            } else {
                return 1 + i + 1 == body.len();
            }
        }
    }
    false
}

/// The kinds of object `CREATE` and `ALTER` name.
const OBJECTS: &[&str] = &[
    "DATABASE",
    "EVENT",
    "FUNCTION",
    "INDEX",
    "INSTANCE",
    "LOGFILE",
    "PROCEDURE",
    "RESOURCE",
    "ROLE",
    "SCHEMA",
    "SERVER",
    "SPATIAL",
    "TABLE",
    "TABLESPACE",
    "TRIGGER",
    "UNDO",
    "USER",
    "VIEW",
];

/// The index of the kind of object a `CREATE` or `ALTER` names: the first word of
/// [`OBJECTS`] after its options (`OR REPLACE`, `TEMPORARY`, `DEFINER = …`, `ALGORITHM = …`,
/// `SQL SECURITY …`, `UNIQUE`, `AGGREGATE`, …), outside parentheses.
fn object(ws: &[W]) -> Option<usize> {
    if !ws.first().is_some_and(|w| w.is("CREATE") || w.is("ALTER")) {
        return None;
    }
    (1..ws.len()).find(|&i| ws[i].depth == 0 && OBJECTS.contains(&ws[i].up.as_str()))
}

/// Whether the text starts with `CREATE` of a stored routine, a trigger or an event, whose
/// body may hold `;`.
fn starts_compound(ws: &[W]) -> bool {
    let first = ws.iter().position(|w| w.kind == Tok::Semi).map_or(ws, |end| &ws[..end]);
    ws.first().is_some_and(|w| w.is("CREATE"))
        && object(first).is_some_and(|i| matches!(first[i].up.as_str(), "PROCEDURE" | "FUNCTION" | "TRIGGER" | "EVENT"))
}

/// Where the `CREATE` of a routine, a trigger or an event at the start of `ws` ends: the `;` after
/// its body, which is one statement or a block (`BEGIN … END`, also nested, with `IF`, `CASE`,
/// `LOOP`, `REPEAT` and `WHILE` inside); the end of the text; or nowhere it can tell (an `END`
/// that closes no block, a block not closed).
fn routine_end(ws: &[W]) -> RoutineEnd {
    let mut blocks = 0usize;
    let mut start = false;
    let mut i = 0;
    while i < ws.len() {
        let w = &ws[i];
        if w.kind == Tok::Semi {
            if blocks == 0 {
                return RoutineEnd::At(i);
            }
            start = true;
            i += 1;
            continue;
        }
        let next = ws.get(i + 1);
        if w.is("END") {
            let Some(left) = blocks.checked_sub(1) else { return RoutineEnd::Lost };
            blocks = left;
            if next.is_some_and(|n| ["IF", "CASE", "LOOP", "REPEAT", "WHILE"].iter().any(|k| n.is(k))) {
                i += 1;
            }
            start = false;
            i += 1;
            continue;
        }
        let opens = match w.up.as_str() {
            "BEGIN" | "CASE" => true,
            "IF" | "WHILE" | "LOOP" => start,
            "REPEAT" => !next.is_some_and(|n| n.kind == Tok::LParen),
            _ => false,
        };
        if opens {
            blocks += 1;
        }
        let label = w.is_op(":") && i > 0 && ws[i - 1].is_name();
        start = label || ["BEGIN", "THEN", "ELSE", "DO", "LOOP", "REPEAT"].iter().any(|k| w.is(k));
        i += 1;
    }
    if blocks == 0 { RoutineEnd::Whole } else { RoutineEnd::Lost }
}

/// Where a routine's `CREATE` ends ([`routine_end`]).
enum RoutineEnd {
    /// At the `;` at this index; statements follow.
    At(usize),
    /// At the end of the text.
    Whole,
    /// Its blocks cannot be followed.
    Lost,
}

/// The index of the parenthesis that closes the one at `i` (or opens the one at `i`), when both
/// are in `ws`.
fn mate(ws: &[W], i: usize) -> Option<usize> {
    let w = ws.get(i).filter(|w| w.mate != 0)?;
    let j = usize::try_from(i as isize + w.mate).ok()?;
    (j < ws.len()).then_some(j)
}

/// A name (possibly qualified) starting at `i`, as written, and the index after it.
fn name_at(ws: &[W], i: usize) -> Option<(String, usize)> {
    let first = ws.get(i).filter(|w| w.is_name())?;
    let mut name = first.text.to_string();
    let mut j = i + 1;
    while ws.get(j).is_some_and(|w| w.kind == Tok::Dot) && ws.get(j + 1).is_some_and(|w| w.is_name() || w.is_op("*")) {
        name.push('.');
        name.push_str(ws[j + 1].text);
        j += 2;
    }
    Some((name, j))
}

/// The index of the first word of `ws` from `from` on (at depth 0) that is one of `words`.
fn find_top(ws: &[W], from: usize, words: &[&str]) -> Option<usize> {
    (from..ws.len()).find(|&i| ws[i].depth == 0 && words.contains(&ws[i].up.as_str()))
}

/// The function calls of `ws`, on the server `judge` judges for.
fn calls(ws: &[W], judge: Judge) -> Vec<Call> {
    let mut out = Vec::new();
    let args = arguments(ws);
    // The procedure of a `CALL` (with its database or not).
    let procedure = ws.first().filter(|w| w.is("CALL")).and_then(|_| name_at(ws, 1)).map(|(_, next)| next - 1);
    for i in 0..ws.len().saturating_sub(1) {
        let w = &ws[i];
        // The statement's own first word, and the procedure of a `CALL`, are no function.
        if i == 0 || ws[i + 1].kind != Tok::LParen || !w.is_name() || procedure == Some(i) {
            continue;
        }
        let name = if w.kind == Tok::QuotedIdent { unquote(w.text).to_ascii_uppercase() } else { w.up.clone() };
        let prev = i.checked_sub(1).map(|p| &ws[p]);
        let qualified = prev.is_some_and(|p| p.kind == Tok::Dot);
        if !qualified
            && w.kind != Tok::QuotedIdent
            && ((NOT_CALLS.contains(&name.as_str())
                && !judge.tables().any(|t| t.unreserved_not_calls.contains(&name.as_str())))
                || syntax_before_paren(ws, i))
        {
            continue;
        }
        // The word before the whole name (`INTO db.t (a)`: before `db`).
        let mut first = i;
        while first >= 2 && ws[first - 1].kind == Tok::Dot && ws[first - 2].is_name() {
            first -= 2;
        }
        let before_name = first.checked_sub(1).map(|p| &ws[p]);
        if before_name.is_some_and(|p| BEFORE_COLUMN_LIST.iter().any(|b| p.is(b))) {
            continue;
        }
        // A common table expression's column list: `name (a, b) AS (…)`.
        if let Some(close) = mate(ws, i + 1)
            && ws.get(close + 1).is_some_and(|w| w.is("AS"))
            && ws.get(close + 2).is_some_and(|w| w.kind == Tok::LParen)
        {
            continue;
        }
        let written = ws[first..=i].iter().map(|w| w.text).collect();
        let names = ws[first..=i]
            .iter()
            .filter(|w| w.kind != Tok::Dot)
            .map(|w| if w.kind == Tok::QuotedIdent { unquote(w.text) } else { w.text.to_string() })
            .collect();
        let quoted = w.kind == Tok::QuotedIdent;
        // `JSON_TABLE (doc, 'path' COLUMNS (…))`: the table function's own syntax. Only the real
        // clause counts: a bare `COLUMNS` directly inside, right after the path's string and
        // right before `(`. Anything else (a column or a call named `columns`) is no clause.
        let columns = name == "JSON_TABLE"
            && mate(ws, i + 1).is_some_and(|close| {
                let depth = ws[i + 1].depth + 1;
                (i + 3..close).any(|j| {
                    ws[j].is("COLUMNS")
                        && ws[j].depth == depth
                        && ws[j - 1].kind == Tok::Str
                        && ws[j - 1].depth == depth
                        && ws.get(j + 1).is_some_and(|w| w.kind == Tok::LParen)
                })
            });
        out.push(Call { name, written, names, qualified, args: args[i + 1], quoted, gap: ws[i + 1].gap, columns });
    }
    out
}

/// How many arguments each pair of parentheses of `ws` holds, by the index of its `(`: none,
/// or one more than the commas directly inside it (`None`: it does not close). One pass.
fn arguments(ws: &[W]) -> Vec<Option<usize>> {
    let mut out = vec![None; ws.len()];
    // The parentheses open at each token: where, and the commas directly inside so far.
    let mut open: Vec<(usize, usize)> = Vec::new();
    for (i, w) in ws.iter().enumerate() {
        match w.kind {
            Tok::LParen => open.push((i, 0)),
            Tok::Comma => {
                if let Some(top) = open.last_mut() {
                    top.1 += 1;
                }
            }
            Tok::RParen => {
                if let Some((at, commas)) = open.pop() {
                    out[at] = Some(if i == at + 1 { 0 } else { commas + 1 });
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether the non-reserved word at `i`, before `(`, is syntax in its place: `= ANY (…)`,
/// `> SOME (…)`, `MATCH (…) AGAINST (…)`, `'$' COLUMNS (…)` of `JSON_TABLE`, `LIKE 'x' ESCAPE
/// (…)`.
fn syntax_before_paren(ws: &[W], i: usize) -> bool {
    let prev = i.checked_sub(1).map(|p| &ws[p]);
    // A derived table's column list: `(SELECT …) AS d (a, b)` without the `AS`.
    if prev.is_some_and(|p| p.kind == Tok::RParen) {
        return true;
    }
    match ws[i].up.as_str() {
        "ANY" | "SOME" => prev.is_some_and(|p| p.kind == Tok::Op),
        "AGAINST" => prev.is_some_and(|p| p.kind == Tok::RParen),
        "COLUMNS" | "ESCAPE" => prev.is_some_and(|p| p.kind == Tok::Str),
        // The type of `CONVERT(x, type)` and of `… RETURNING type` (`JSON_VALUE`).
        t if CAST_TYPES.contains(&t) => {
            prev.is_some_and(|p| p.is("RETURNING"))
                || (prev.is_some_and(|p| p.kind == Tok::Comma) && opener(ws, i).is_some_and(|o| o.is("CONVERT")))
                // A column's type in `JSON_TABLE (… COLUMNS (d DATETIME(6) PATH …))`.
                || (prev.is_some_and(|p| p.is_name()) && opener(ws, i).is_some_and(|o| o.is("COLUMNS")))
        }
        _ => false,
    }
}

/// The types `CAST`, `CONVERT` and `RETURNING` take, with a precision in parentheses.
const CAST_TYPES: &[&str] = &["BINARY", "CHAR", "DATETIME", "DECIMAL", "DOUBLE", "FLOAT", "NCHAR", "TIME"];

/// The word before the parenthesis that encloses the token at `i`.
fn opener<'c, 'a>(ws: &'c [W<'a>], i: usize) -> Option<&'c W<'a>> {
    let depth = ws[i].depth.checked_sub(1)?;
    let open = (0..i).rev().find(|&j| ws[j].kind == Tok::LParen && ws[j].depth == depth)?;
    open.checked_sub(1).map(|j| &ws[j])
}

/// A quoted name's text without its quotes.
fn unquote(text: &str) -> String {
    let q = text.chars().next().unwrap_or('`');
    let inner = text.get(1..text.len().saturating_sub(1)).unwrap_or("");
    inner.replace(&format!("{q}{q}"), &q.to_string())
}

/// What the function calls of `ws` add to `risk`. In a statement that changes the schema, only
/// the calls that act on the server count (a column definition or an index's key part looks
/// like a call too, and such a statement is no read anyway).
fn with_calls(mut risk: Risk, ws: &[W], judge: Judge) -> Risk {
    let schema = risk.class == Class::Ddl;
    for c in calls(ws, judge) {
        if c.builtin(judge) {
            let danger = if SERVER_FILES.contains(&c.name.as_str()) {
                Some(Danger::ServerFile)
            } else if SERVER_ACTIONS.contains(&c.name.as_str()) {
                Some(Danger::ServerAction)
            } else {
                None
            };
            risk.danger = risk.danger.or(danger);
        } else if !schema && (risk.explain == Explain::Plan || !sequence_write(&c, judge)) {
            risk.runs_code = true;
            risk.unchecked_call = risk.unchecked_call.or_else(|| Some(c.written.clone()));
            // `EXPLAIN ANALYZE` runs it: what it writes where the rollback does not reach (a
            // MyISAM table) stays, so it asks like code it cannot see, and nothing lets it run on
            // a read-only policy.
            let measured = risk.explain == Explain::Analyze;
            if measured {
                risk.danger = risk.danger.or(Some(Danger::AnalyzeRunsCode));
            }
            let call = StoredCall { names: c.names, written: c.written, measured };
            if !risk.stored_calls.contains(&call) {
                risk.stored_calls.push(call);
            }
        }
    }
    risk
}

/// The risk of one statement (its tokens) on the server `judge` judges for.
fn statement(ws: &[W], judge: Judge) -> Risk {
    let mut risk = kind(ws, judge);
    // What `ANALYZE` names is read on its own (its `FORMAT=JSON (` is no call).
    let ws = analyzed(ws);
    // A locking read anywhere (a subquery of a `SET`, a `SHOW … WHERE`, …) takes row locks; what
    // `EXPLAIN` only plans takes none.
    if risk.class < Class::Write && risk.explain != Explain::Plan && locks(ws) && !routine_body(ws) {
        risk.class = Class::Write;
    }
    let risk = if routine_body(ws) { risk } else { with_calls(risk, ws, judge) };
    // On an engine with sequences, taking a sequence's next value changes it (nothing undoes
    // it); not in a stored body, a DDL statement or a plan the server only makes.
    let risk = if risk.class != Class::Ddl
        && risk.explain != Explain::Plan
        && !routine_body(ws)
        && judge.tables().any(|t| t.sequences)
        && advances_sequence(ws, judge)
    {
        Risk { writes: true, class: risk.class.max(Class::Write), ..risk }
    } else {
        risk
    };
    let harmless = matches!(risk.class, Class::Read | Class::Session | Class::Tx);
    if harmless && has_write_word(ws) { unrecognized() } else { risk }
}

/// Whether `ws` takes a sequence's next value or sets it: `NEXT VALUE FOR`, a call of
/// `NEXTVAL` or `SETVAL` ([`calls`]: not a common table expression's column list), or a name
/// ending in `.nextval` in an expression, quoted or not (MariaDB reads the last part of the
/// name unquoted). Reading its state (`LASTVAL`, `PREVIOUS VALUE FOR`, `s.currval`,
/// `s.lastval`) does not change it, nor does an object named `nextval` ([`names_object`]).
fn advances_sequence(ws: &[W], judge: Judge) -> bool {
    ws.windows(3).any(|w| w[0].is("NEXT") && w[1].is("VALUE") && w[2].is("FOR"))
        || calls(ws, judge).iter().any(|c| sequence_call(&c.name))
        || (1..ws.len()).any(|i| {
            ws[i - 1].kind == Tok::Dot
                && is_named(&ws[i], "NEXTVAL")
                && !ws.get(i + 1).is_some_and(|w| matches!(w.kind, Tok::Dot | Tok::LParen))
                && !names_object(ws, i)
        })
}

/// On an engine with sequences, `NEXTVAL(…)` or `SETVAL(…)` written as the server reads its own
/// function (no database, no quotes, nothing before its `(`) is no unknown function: it makes
/// the statement a write ([`advances_sequence`]) wherever that applies (not in a plan-only
/// `EXPLAIN`, where it stays a call).
fn sequence_write(c: &Call, judge: Judge) -> bool {
    sequence_call(&c.name) && !c.qualified && !c.quoted && c.gap == Gap::None && judge.tables().any(|t| t.sequences)
}

/// A call that advances or sets a sequence on MariaDB (name upper case).
fn sequence_call(name: &str) -> bool {
    name == "NEXTVAL" || name == "SETVAL"
}

/// Whether `w` is the name `name` (upper case), quoted or not.
fn is_named(w: &W, name: &str) -> bool {
    if w.kind == Tok::QuotedIdent { unquote(w.text).eq_ignore_ascii_case(name) } else { w.is(name) }
}

/// Words after which a (qualified) name is a table's: what [`names_object`] reads.
const BEFORE_TABLE: &[&str] = &["JOIN", "TABLE", "INTO", "DESCRIBE", "DESC", "SEQUENCE", "VIEW"];

/// Whether the name whose last part is at `last` names an object, not a value: a table right
/// after `FROM` (not a period's bound), `JOIN`, `TABLE`, `INTO`, `DESCRIBE`, `SEQUENCE`, `VIEW`,
/// after the statement's own `UPDATE`, `INSERT`, `REPLACE`, `DELETE` or `EXPLAIN`, after a
/// `SHOW`'s own `IN`, or the sequence the built-in `LASTVAL(…)` and `PREVIOUS VALUE FOR` read.
/// Anywhere else (a list of tables after a comma, `STRAIGHT_JOIN`, which is also an option of
/// `SELECT`, …) it is no object: when unsure, a value.
fn names_object(ws: &[W], last: usize) -> bool {
    let mut first = last;
    while first >= 2 && ws[first - 1].kind == Tok::Dot && ws[first - 2].is_name() {
        first -= 2;
    }
    let Some(before) = first.checked_sub(1) else { return false };
    let w = &ws[before];
    // A word written after a dot is a name (`t.from`), no keyword.
    if before >= 1 && ws[before - 1].kind == Tok::Dot {
        return false;
    }
    if w.kind == Tok::LParen {
        // The built-in only: unquoted, without a database, not the procedure of a `CALL`.
        return before >= 1
            && ws[before - 1].is("LASTVAL")
            && !(before >= 2 && (ws[before - 2].kind == Tok::Dot || ws[before - 2].is("CALL")));
    }
    // A period's bounds are values: `FOR SYSTEM_TIME FROM … TO …`, `FOR PORTION OF p FROM … TO …`.
    let period = before >= 1
        && (ws[before - 1].is("SYSTEM_TIME") || (before >= 2 && ws[before - 2].is("OF") && ws[before - 1].is_name()));
    BEFORE_TABLE.iter().any(|b| w.is(b))
        || (w.is("FROM") && !period && table_from(ws, before))
        || (matches!(w.up.as_str(), "UPDATE" | "INSERT" | "REPLACE" | "DELETE" | "EXPLAIN") && before == 0)
        // `SHOW COLUMNS IN t`: at the statement's own level only (a condition's `IN` takes
        // parentheses there; `POSITION(… IN …)` takes a value).
        || (w.is("IN") && w.depth == 0 && ws[0].is("SHOW"))
        || (w.is("FOR") && before >= 2 && ws[before - 1].is("VALUE") && ws[before - 2].is("PREVIOUS"))
}

/// Whether the `FROM` at `at` reads tables: at the statement's own level, or directly in a
/// query in parentheses; not inside a function's parentheses (`EXTRACT(DAY FROM x)`).
fn table_from(ws: &[W], at: usize) -> bool {
    let depth = ws[at].depth;
    if depth == 0 {
        return true;
    }
    let open = (0..at).rev().find(|&j| ws[j].depth < depth);
    open.is_some_and(|o| ws.get(o + 1).is_some_and(|w| w.is("SELECT") || w.is("WITH")))
}

/// Whether `ws` creates or changes a routine, a trigger, an event or a view: the body is stored,
/// not run.
fn routine_body(ws: &[W]) -> bool {
    object(ws).is_some_and(|i| matches!(ws[i].up.as_str(), "PROCEDURE" | "FUNCTION" | "TRIGGER" | "EVENT" | "VIEW"))
}

/// Whether a word of [`WRITE_WORDS`] appears in `ws` past its first word, other than where a
/// read uses it (`FOR UPDATE`, `LOCK IN SHARE MODE`, the functions `INSERT()` and `REPLACE()`,
/// `SHOW CREATE …`) or as a name after a `.`. Such a word, or `INTO`, `OUTFILE` or `DUMPFILE`,
/// in backticks counts too unless it is plainly a name (after a `.` or `AS`): a keyword
/// quoted where the statement's syntax wants it is a syntax error to the server, and the
/// classifier does not read it as harmless either.
fn has_write_word(ws: &[W]) -> bool {
    (1..ws.len()).any(|i| {
        let w = &ws[i];
        let prev = &ws[i - 1];
        if w.kind == Tok::QuotedIdent {
            let k = key(w);
            let suspect = WRITE_WORDS.contains(&k.as_str()) || ["INTO", "OUTFILE", "DUMPFILE"].contains(&k.as_str());
            return suspect && prev.kind != Tok::Dot && !prev.is("AS");
        }
        if !WRITE_WORDS.contains(&w.up.as_str()) || prev.kind == Tok::Dot {
            return false;
        }
        let next = ws.get(i + 1);
        let allowed = (w.is("UPDATE") && prev.is("FOR"))
            || ((w.is("INSERT") || w.is("REPLACE")) && next.is_some_and(|n| n.kind == Tok::LParen))
            || (w.is("LOCK") && next.is_some_and(|n| n.is("IN")))
            || (w.is("CREATE") && prev.is("SHOW"));
        !allowed
    })
}

/// The risk of one statement by its form, before its calls (on the server `judge` judges for).
fn kind(ws: &[W], judge: Judge) -> Risk {
    let Some(first) = ws.first() else { return Risk::of(Class::Unknown) };
    let word = |i: usize| ws.get(i).map_or("", |w| w.up.as_str());
    if first.kind == Tok::LParen {
        return query(ws);
    }
    match first.up.as_str() {
        "SELECT" | "TABLE" | "VALUES" => query(ws),
        "WITH" => with(ws),
        "SHOW" | "HELP" => Risk::of(Class::Read),
        "EXPLAIN" | "DESCRIBE" | "DESC" => explain(ws, judge),
        "DO" => {
            let code = calls(ws, judge).iter().any(|c| !c.builtin(judge));
            if code {
                Risk { runs_code: true, ..Risk::danger(Class::Procedural, Danger::Procedural) }
            } else {
                query(ws)
            }
        }
        "USE" => Risk::session(true),
        "SET" => set(ws),
        "INSERT" | "REPLACE" => insert(ws),
        "UPDATE" => update(ws, 0),
        "DELETE" => delete(ws, 0),
        "CREATE" => create(ws, judge),
        "ALTER" => alter(ws, judge),
        "DROP" => drop(ws),
        "RENAME" => {
            let mut r = ddl(Some(Danger::Rename));
            r.target = name_at(ws, 2).map(|(n, _)| n);
            r
        }
        "TRUNCATE" => {
            let at = if word(1) == "TABLE" { 2 } else { 1 };
            let mut r = ddl(Some(Danger::Truncate));
            r.writes = true;
            r.target = name_at(ws, at).map(|(n, _)| n);
            r
        }
        "GRANT" | "REVOKE" => ddl(Some(Danger::Privileges)),
        // Its characteristics are words: a quoted one is no statement this module knows.
        "START" if word(1) == "TRANSACTION" && ws.iter().any(|w| w.kind == Tok::QuotedIdent) => unrecognized(),
        "START" if word(1) == "TRANSACTION" => {
            let read_write = (2..ws.len().saturating_sub(1)).any(|i| ws[i].is("READ") && ws[i + 1].is("WRITE"));
            Risk { read_write, implicit_commit: true, ..Risk::of(Class::Tx) }
        }
        "BEGIN" if ws.len() == 1 || (ws.len() == 2 && word(1) == "WORK") => {
            Risk { implicit_commit: true, ..Risk::of(Class::Tx) }
        }
        "COMMIT" | "ROLLBACK" | "SAVEPOINT" => Risk::of(Class::Tx),
        "RELEASE" if word(1) == "SAVEPOINT" => Risk::of(Class::Tx),
        "UNLOCK" if matches!(word(1), "TABLE" | "TABLES" | "INSTANCE") => Risk::of(Class::Tx),
        "LOCK" if matches!(word(1), "TABLE" | "TABLES") => {
            Risk { implicit_commit: true, ..Risk::danger(Class::Write, Danger::Locks) }
        }
        "LOCK" if word(1) == "INSTANCE" => Risk::danger(Class::Maintenance, Danger::Locks),
        "HANDLER" => Risk::danger(Class::Write, Danger::Locks),
        "XA" if word(1) == "RECOVER" => Risk::of(Class::Read),
        "XA" => Risk::danger(Class::Tx, Danger::ServerCommand),
        "CALL" => Risk { runs_code: true, ..Risk::danger(Class::Procedural, Danger::Procedural) },
        "PREPARE" => Risk::danger(Class::Session, Danger::DynamicSql),
        "EXECUTE" => Risk::danger(Class::Unknown, Danger::UnknownPrepared),
        "DEALLOCATE" if word(1) == "PREPARE" => Risk::session(true),
        "LOAD" if matches!(word(1), "DATA" | "XML") => {
            let target = find_top(ws, 1, &["TABLE"]).and_then(|i| name_at(ws, i + 1)).map(|(n, _)| n);
            Risk { danger: Some(Danger::FileAccess), ..Risk::writing(Class::Write, target) }
        }
        "LOAD" if word(1) == "INDEX" => maintenance(None),
        "ANALYZE" if analyzes_statement(ws) => analyze(ws, judge),
        // Only `ANALYZE [NO_WRITE_TO_BINLOG | LOCAL] TABLE …` is maintenance; anything else is
        // not known.
        "ANALYZE" if !analyzes_table(ws) => unrecognized(),
        "ANALYZE" | "OPTIMIZE" | "CHECK" | "CHECKSUM" | "REPAIR" | "CACHE" => maintenance(None),
        "FLUSH" => {
            let locks = ws.windows(3).any(|w| w[0].is("WITH") && w[1].is("READ") && w[2].is("LOCK"))
                || ws.windows(2).any(|w| w[0].is("FOR") && w[1].is("EXPORT"));
            maintenance(Some(if locks { Danger::Locks } else { Danger::ServerCommand }))
        }
        "KILL" | "SHUTDOWN" | "RESTART" | "INSTALL" | "UNINSTALL" | "CLONE" | "RESET" | "PURGE" | "CHANGE" | "STOP"
        | "START" => maintenance(Some(Danger::ServerCommand)),
        "BINLOG" => Risk::danger(Class::Unknown, Danger::ServerCommand),
        "IMPORT" if word(1) == "TABLE" => ddl(None),
        "GET" if matches!(word(1), "DIAGNOSTICS" | "CURRENT" | "STACKED") => Risk::of(Class::Read),
        "SIGNAL" | "RESIGNAL" => Risk::of(Class::Read),
        _ => unrecognized(),
    }
}

/// A statement that changes the schema, committing the open transaction first.
fn ddl(danger: Option<Danger>) -> Risk {
    Risk { danger, implicit_commit: true, ..Risk::of(Class::Ddl) }
}

/// A maintenance statement, committing the open transaction first.
fn maintenance(danger: Option<Danger>) -> Risk {
    Risk { danger, implicit_commit: true, ..Risk::of(Class::Maintenance) }
}

/// Whether `ws` has a locking clause: `FOR UPDATE`, `FOR SHARE`, `LOCK IN SHARE MODE`.
/// Its words are compared quoted or not: `` FOR `UPDATE` `` is a syntax error to the server and
/// no read either, and names that spell a locking clause (`` SELECT `for` `update` ``) are
/// refused too, the safe side.
fn locks(ws: &[W]) -> bool {
    let is = |w: &W, word: &str| w.is_name() && key(w) == word;
    ws.windows(2).any(|w| is(&w[0], "FOR") && (is(&w[1], "UPDATE") || is(&w[1], "SHARE")))
        || ws.windows(4).any(|w| is(&w[0], "LOCK") && is(&w[1], "IN") && is(&w[2], "SHARE") && is(&w[3], "MODE"))
}

/// A query (`SELECT`, `TABLE`, `VALUES`, in parentheses or not, with `WITH` before it).
fn query(ws: &[W]) -> Risk {
    let locks = locks(ws);
    let class = if locks { Class::Write } else { Class::Read };
    let intos: Vec<usize> = (0..ws.len()).filter(|&i| ws[i].is("INTO")).collect();
    if intos.iter().any(|&i| ws.get(i + 1).is_some_and(|w| w.is("OUTFILE") || w.is("DUMPFILE"))) {
        return Risk::danger(Class::Write, Danger::FileAccess);
    }
    let into = match intos.as_slice() {
        [] => return Risk::of(class),
        [into] => *into,
        _ => return unrecognized(),
    };
    // `INTO @a, @b`: only the session's user variables.
    let mut i = into + 1;
    loop {
        if !ws.get(i).is_some_and(|w| w.kind == Tok::Variable && !w.text.starts_with("@@")) {
            return unrecognized();
        }
        if ws.get(i + 1).is_some_and(|w| w.kind == Tok::Comma) {
            i += 2;
        } else {
            break;
        }
    }
    if locks { Risk::of(Class::Write) } else { Risk::session(true) }
}

/// The index of the statement a `WITH …` is for, after its common table expressions.
fn with_main(ws: &[W]) -> Option<usize> {
    let mut i = 1;
    if ws.get(i).is_some_and(|w| w.is("RECURSIVE")) {
        i += 1;
    }
    loop {
        if !ws.get(i).is_some_and(|w| w.is_name()) {
            return None;
        }
        i += 1;
        if ws.get(i).is_some_and(|w| w.kind == Tok::LParen) {
            i = mate(ws, i)? + 1;
        }
        if !ws.get(i).is_some_and(|w| w.is("AS")) || !ws.get(i + 1).is_some_and(|w| w.kind == Tok::LParen) {
            return None;
        }
        i = mate(ws, i + 1)? + 1;
        if ws.get(i).is_some_and(|w| w.kind == Tok::Comma) {
            i += 1;
        } else {
            return Some(i);
        }
    }
}

/// Whether the token at `i` starts a query: `SELECT`, `TABLE`, `VALUES`, `(`.
fn starts_query(ws: &[W], i: usize) -> bool {
    ws.get(i).is_some_and(|w| w.kind == Tok::LParen || w.is("SELECT") || w.is("TABLE") || w.is("VALUES"))
}

/// `WITH …` and the statement it is for (a query, `UPDATE` or `DELETE`).
fn with(ws: &[W]) -> Risk {
    match with_main(ws) {
        Some(i) if starts_query(ws, i) => query(ws),
        Some(i) if ws.get(i).is_some_and(|w| w.is("UPDATE")) => update(ws, i),
        Some(i) if ws.get(i).is_some_and(|w| w.is("DELETE")) => delete(ws, i),
        _ => unrecognized(),
    }
}

/// MariaDB's `ANALYZE [FORMAT=<v>] <statement>` (not `ANALYZE TABLE`): it runs the statement.
fn analyzes_statement(ws: &[W]) -> bool {
    // `ANALYZE` (or `EXPLAIN`) again is no statement it names: read as not known.
    ws.get(1).is_some_and(|w| w.is("FORMAT") || w.is("ANALYZE") || w.is("EXPLAIN") || starts_analyzed(w))
}

/// `ANALYZE [NO_WRITE_TO_BINLOG | LOCAL] TABLE …`.
fn analyzes_table(ws: &[W]) -> bool {
    let at = if ws.get(1).is_some_and(|w| w.is("NO_WRITE_TO_BINLOG") || w.is("LOCAL")) { 2 } else { 1 };
    ws.get(at).is_some_and(|w| w.is("TABLE") || w.is("TABLES"))
}

/// `ANALYZE FORMAT = <v>` with a name or a quoted string as `<v>` (the server refuses
/// anything else).
fn format_given(ws: &[W]) -> bool {
    ws.get(2).is_some_and(|w| w.is_op("=")) && ws.get(3).is_some_and(|w| w.is_name() || w.kind == Tok::Str)
}

/// The first word of a statement `ANALYZE` names (one: never `ANALYZE` or `EXPLAIN` again).
fn starts_analyzed(w: &W) -> bool {
    w.kind == Tok::LParen
        || ["SELECT", "VALUES", "WITH", "INSERT", "REPLACE", "UPDATE", "DELETE"].iter().any(|k| w.is(k))
}

/// Whether `rest` starts a statement `ANALYZE` names: one of [`starts_analyzed`]'s words, or
/// parentheses around a query (`SELECT`, `WITH`, `VALUES` after the opening ones).
fn names_statement(rest: &[W]) -> bool {
    match rest.iter().position(|w| w.kind != Tok::LParen) {
        Some(0) => rest.first().is_some_and(starts_analyzed),
        Some(i) => ["SELECT", "WITH", "VALUES"].iter().any(|k| rest[i].is(k)),
        None => false,
    }
}

/// The statement `ws` names when it is `ANALYZE [FORMAT=<v>] <statement>`, else `ws`.
fn analyzed<'a, 'b>(ws: &'b [W<'a>]) -> &'b [W<'a>] {
    if !ws.first().is_some_and(|w| w.is("ANALYZE")) || !analyzes_statement(ws) {
        return ws;
    }
    let at = if ws[1].is("FORMAT") { 4 } else { 1 };
    match ws.get(at..) {
        Some(rest) if names_statement(rest) && (at == 1 || format_given(ws)) => rest,
        _ => ws,
    }
}

/// [`analyzes_statement`]: MariaDB runs the statement to measure it, so it is judged as
/// `EXPLAIN ANALYZE` of it is: the statement's own risk, rolled back ([`Explain::Analyze`]: the
/// driver undoes it, and refuses it when the rollback would not reach its tables). Read so in
/// every reading: a MySQL reading may be a MariaDB server's until the session says (MySQL
/// refuses the text, inside the same undo).
fn analyze(ws: &[W], judge: Judge) -> Risk {
    let at = if ws[1].is("FORMAT") {
        if !format_given(ws) {
            return unrecognized();
        }
        4
    } else {
        1
    };
    match ws.get(at..) {
        Some(rest) if names_statement(rest) => Risk { explain: Explain::Analyze, ..kind(rest, judge) },
        _ => unrecognized(),
    }
}

/// `EXPLAIN`, `DESCRIBE`, `DESC`: of a statement, of a table, or of another connection.
fn explain(ws: &[W], judge: Judge) -> Risk {
    let mut i = 1;
    let mut analyze = false;
    let mut into = false;
    loop {
        match ws.get(i) {
            Some(w) if w.is("ANALYZE") => {
                analyze = true;
                i += 1;
            }
            Some(w) if w.is("EXTENDED") || w.is("PARTITIONS") => i += 1,
            Some(w) if w.is("FORMAT") && ws.get(i + 1).is_some_and(|w| w.is_op("=")) => i += 3,
            Some(w) if w.is("INTO") && ws.get(i + 1).is_some_and(|w| w.kind == Tok::Variable) => {
                into = true;
                i += 2;
            }
            Some(w) if w.is("FOR") && ws.get(i + 1).is_some_and(|w| w.is("SCHEMA") || w.is("DATABASE")) => i += 3,
            _ => break,
        }
    }
    let Some(next) = ws.get(i) else { return unrecognized() };
    if next.is("FOR") && ws.get(i + 1).is_some_and(|w| w.is("CONNECTION")) {
        return Risk::of(Class::Read);
    }
    let rest = &ws[i..];
    let statement = next.kind == Tok::LParen
        || ["SELECT", "TABLE", "VALUES", "WITH", "INSERT", "REPLACE", "UPDATE", "DELETE"].iter().any(|k| next.is(k));
    if !statement {
        // A table, and a column of it or a pattern of its columns' names.
        let Some((_, after)) = name_at(ws, i).filter(|_| !analyze && !into) else { return unrecognized() };
        return match &ws[after..] {
            [] => Risk::of(Class::Read),
            [w] if w.is_name() || w.kind == Tok::Str => Risk::of(Class::Read),
            _ => unrecognized(),
        };
    }
    let inner = kind(rest, judge);
    let mut risk = if analyze {
        Risk { explain: Explain::Analyze, ..inner }
    } else {
        // Only planned: a query's locks are not taken. MySQL refuses the plan of a write in a
        // read-only transaction, so that is one that changes no rows.
        let dml = ["INSERT", "REPLACE", "UPDATE", "DELETE"].iter().any(|k| next.is(k))
            || (next.is("WITH") && with_main(rest).is_some_and(|m| !starts_query(rest, m)));
        match inner.danger {
            Some(Danger::Unrecognized | Danger::TooComplex | Danger::ExecutableComment | Danger::FileAccess) => {
                Risk { explain: Explain::Plan, ..inner }
            }
            _ => Risk { explain: Explain::Plan, ..Risk::of(if dml { Class::Write } else { Class::Read }) },
        }
    };
    if into && risk.class == Class::Read {
        // The plan goes into a user variable.
        risk = Risk { class: Class::Session, safe_setting: true, ..risk };
    } else if into {
        risk = worse(risk, Risk::session(false));
    }
    risk
}

/// `INSERT` or `REPLACE`.
fn insert(ws: &[W]) -> Risk {
    let mut i = 1;
    while ws
        .get(i)
        .is_some_and(|w| ["LOW_PRIORITY", "DELAYED", "HIGH_PRIORITY", "IGNORE", "INTO"].iter().any(|k| w.is(k)))
    {
        i += 1;
    }
    Risk::writing(Class::Write, name_at(ws, i).map(|(n, _)| n))
}

/// `UPDATE` (its keyword at `at`).
fn update(ws: &[W], at: usize) -> Risk {
    let mut i = at + 1;
    while ws.get(i).is_some_and(|w| w.is("LOW_PRIORITY") || w.is("IGNORE")) {
        i += 1;
    }
    let target = name_at(ws, i).map(|(n, _)| n);
    let Some(set) = find_top(ws, i, &["SET"]) else { return unrecognized() };
    let tables = &ws[i..set];
    let multi = tables.iter().any(|w| w.depth == 0 && (w.kind == Tok::Comma || w.is("JOIN")));
    let targets = if multi { set_targets(ws, set) } else { None };
    let no_where = filter(ws, set).or_else(|| targets.and_then(|t| other_tables(&t, tables, ws, set)));
    let danger = no_where.map(|_| Danger::UpdateAll);
    Risk { no_where, danger, ..Risk::writing(Class::Write, target) }
}

/// `DELETE` (its keyword at `at`), single- or multi-table.
fn delete(ws: &[W], at: usize) -> Risk {
    let mut i = at + 1;
    while ws.get(i).is_some_and(|w| ["LOW_PRIORITY", "QUICK", "IGNORE"].iter().any(|k| w.is(k))) {
        i += 1;
    }
    let from = ws.get(i).is_some_and(|w| w.is("FROM"));
    if from {
        i += 1;
    }
    let target = name_at(ws, i).map(|(n, _)| n);
    // `DELETE t1, t2 FROM …` or `DELETE FROM t1, t2 USING …`: the tables it deletes from, and
    // where the tables it reads are named.
    let using = find_top(ws, i, &["USING"]).filter(|&u| ws.get(u + 1).is_some_and(|w| w.kind != Tok::LParen));
    let multi = match (from, using) {
        (true, Some(u)) => Some((name_list(&ws[i..u]), u + 1)),
        (false, _) => find_top(ws, i, &["FROM"]).map(|f| (name_list(&ws[i..f]), f + 1)),
        (true, None) => None,
    };
    let no_where = filter(ws, i).or_else(|| {
        let (targets, tables) = multi?;
        let end = find_top(ws, tables, &["WHERE"]).unwrap_or(ws.len());
        other_tables(&targets?, &ws[tables..end], ws, tables)
    });
    let danger = no_where.map(|_| Danger::DeleteAll);
    Risk { no_where, danger, ..Risk::writing(Class::Write, target) }
}

/// The names of a list (`t1, db.t2, t3.*`), each the last part of the name in upper case and
/// without quotes; `None` when an item is not a name.
fn name_list(ws: &[W]) -> Option<Vec<String>> {
    split_commas(ws)
        .iter()
        .map(|item| {
            let item = match item {
                [rest @ .., dot, star] if dot.kind == Tok::Dot && star.is_op("*") => rest,
                _ => item,
            };
            let (_, next) = name_at(item, 0)?;
            (next == item.len()).then(|| key(&item[next - 1]))
        })
        .collect()
}

/// A name in upper case and without quotes.
fn key(w: &W) -> String {
    if w.kind == Tok::QuotedIdent { unquote(w.text).to_ascii_uppercase() } else { w.up.clone() }
}

/// The tables a multi-table `UPDATE` changes: the qualifiers of the columns its `SET` (at
/// `set`) assigns; `None` when one is not qualified (it could be any table's).
fn set_targets(ws: &[W], set: usize) -> Option<Vec<String>> {
    let end = find_top(ws, set + 1, &["WHERE", "ORDER", "LIMIT"]).unwrap_or(ws.len());
    split_commas(&ws[set + 1..end])
        .iter()
        .map(|item| {
            let eq = item.iter().position(|w| w.is_op("="))?;
            match &item[..eq] {
                [.., q, dot, c] if dot.kind == Tok::Dot && q.is_name() && c.is_name() => Some(key(q)),
                _ => None,
            }
        })
        .collect()
}

/// Whether a multi-table statement whose `WHERE` names a column reads no column of the tables
/// it changes (`targets`) in its `WHERE` (looked for from `from` on) or in the joins of its
/// table list (`tables`): every column it names there is qualified with another table's name.
/// `None` when it reads one of them, or may (an unqualified column, a join `USING (…)`).
fn other_tables(targets: &[String], tables: &[W], ws: &[W], from: usize) -> Option<NoWhere> {
    let at = find_top(ws, from, &["WHERE"])?;
    let end = find_top(ws, at + 1, &["ORDER", "LIMIT"]).unwrap_or(ws.len());
    let cond = &ws[at + 1..end];
    if tables.windows(2).any(|w| w[0].is("USING") && w[1].kind == Tok::LParen) {
        return None;
    }
    let joins = tables.iter().position(|w| w.is("ON")).map_or(&tables[..0], |on| &tables[on..]);
    let mut qualifiers = Vec::new();
    for (in_where, part) in [(true, cond), (false, joins)] {
        for i in 0..part.len() {
            let w = &part[i];
            let dotted = |j: usize| part.get(j).is_some_and(|d| d.kind == Tok::Dot);
            if !w.is_name() || part.get(i + 1).is_some_and(|n| n.kind == Tok::LParen) {
                continue;
            }
            if dotted(i + 1) && part.get(i + 2).is_some_and(|n| n.is_name()) && !dotted(i + 3) {
                // `q.c`: the qualifier.
                qualifiers.push(key(w));
            } else if in_where && !dotted(i + 1) && (i == 0 || !dotted(i - 1)) && names_a_column(&part[i..=i]) {
                // An unqualified column: it may be a target's.
                return None;
            }
        }
    }
    (!qualifiers.iter().any(|q| targets.contains(q))).then_some(NoWhere::OtherTables)
}

/// Whether the `WHERE` of an `UPDATE` or `DELETE` (looked for from `from` on) may let every row
/// through.
fn filter(ws: &[W], from: usize) -> Option<NoWhere> {
    let Some(at) = find_top(ws, from, &["WHERE"]) else { return Some(NoWhere::Missing) };
    let end = find_top(ws, at + 1, &["ORDER", "LIMIT"]).unwrap_or(ws.len());
    let cond = &ws[at + 1..end];
    if always_true(cond, 0) {
        return Some(NoWhere::AlwaysTrue);
    }
    (!names_a_column(cond)).then_some(NoWhere::NoColumn)
}

/// Whether condition `c` names a column (or anything else that may be one).
fn names_a_column(c: &[W]) -> bool {
    let mut interval = false;
    (0..c.len()).any(|i| {
        let w = &c[i];
        interval |= w.is("INTERVAL");
        let call = c.get(i + 1).is_some_and(|n| n.kind == Tok::LParen);
        let after = |word: &str| i > 0 && c[i - 1].is(word);
        match w.kind {
            Tok::QuotedIdent => !call,
            Tok::Ident | Tok::Keyword => {
                let introducer = w.text.starts_with('_') && c.get(i + 1).is_some_and(|n| n.kind == Tok::Str);
                let unit = interval && UNITS.contains(&w.up.as_str());
                !call && !introducer && !unit && !after("COLLATE") && !NOT_COLUMNS.contains(&w.up.as_str())
            }
            _ => false,
        }
    })
}

/// `c` without the parentheses around all of it.
fn unwrap<'c, 'a>(mut c: &'c [W<'a>]) -> &'c [W<'a>] {
    while c.len() >= 2 && c[0].kind == Tok::LParen && mate(c, 0) == Some(c.len() - 1) {
        c = &c[1..c.len() - 1];
    }
    c
}

/// `c` split at its top-level `OR` (and `||`), or `AND` (and `&&`).
fn split_logic<'c, 'a>(c: &'c [W<'a>], or: bool) -> Vec<&'c [W<'a>]> {
    let depth = c.first().map_or(0, |w| w.depth);
    let (word, op) = if or { ("OR", "|") } else { ("AND", "&") };
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < c.len() {
        let doubled = c[i].is_op(op) && c.get(i + 1).is_some_and(|n| n.is_op(op));
        if c[i].depth == depth && (c[i].is(word) || doubled) {
            parts.push(&c[start..i]);
            i += if doubled { 2 } else { 1 };
            start = i;
        } else {
            i += 1;
        }
    }
    parts.push(&c[start..]);
    parts
}

/// `c` split at its top-level commas.
fn split_commas<'c, 'a>(c: &'c [W<'a>]) -> Vec<&'c [W<'a>]> {
    let depth = c.first().map_or(0, |w| w.depth);
    c.split(|w| w.kind == Tok::Comma && w.depth == depth).collect()
}

/// Whether condition `c` is recognised as always true (see the module docs). Gives up past a
/// small nesting.
fn always_true(c: &[W], nesting: usize) -> bool {
    if nesting > 32 {
        return false;
    }
    let c = unwrap(c);
    let ors = split_logic(c, true);
    if ors.len() > 1 {
        return ors.iter().any(|p| always_true(p, nesting + 1));
    }
    let ands = split_logic(c, false);
    if ands.len() > 1 {
        return ands.iter().all(|p| always_true(p, nesting + 1));
    }
    match c {
        [w] if w.is("TRUE") => true,
        [w] if w.kind == Tok::Number => w.text.parse::<f64>().is_ok_and(|n| n != 0.0),
        [n, w] if n.is("NOT") => w.is("FALSE") || (w.kind == Tok::Number && w.text.parse::<f64>() == Ok(0.0)),
        _ => same_sides(c),
    }
}

/// Whether `c` is `x = x` or `x <=> x` (the same tokens on both sides).
fn same_sides(c: &[W]) -> bool {
    let depth = c.first().map_or(0, |w| w.depth);
    let Some(eq) = (0..c.len()).find(|&i| c[i].depth == depth && c[i].is_op("=")) else { return false };
    let (mut left, mut right) = (&c[..eq], &c[eq + 1..]);
    let before = left.last();
    if before.is_some_and(|w| w.is_op("<")) && right.first().is_some_and(|w| w.is_op(">")) {
        left = &left[..left.len() - 1];
        right = &right[1..];
    } else if before.is_some_and(|w| w.kind == Tok::Op) || right.first().is_some_and(|w| w.kind == Tok::Op) {
        return false;
    }
    // A name, quoted or not, in upper case; any other token as written.
    let same = |a: &W, b: &W| match (a.is_name(), b.is_name()) {
        (true, true) => key(a) == key(b),
        (false, false) => a.kind == b.kind && a.text == b.text,
        _ => false,
    };
    !left.is_empty() && left.len() == right.len() && left.iter().zip(right).all(|(a, b)| same(a, b))
}

/// `CREATE …`.
fn create(ws: &[W], judge: Judge) -> Risk {
    let Some(i) = object(ws) else { return unrecognized() };
    let temporary = ws[1..i].iter().any(|w| w.is("TEMPORARY"));
    let object = ws[i].up.as_str();
    if ws.iter().any(|w| w.is("SONAME")) {
        // A loadable function: the server loads a shared library.
        return maintenance(Some(Danger::ServerCommand));
    }
    match object {
        "USER" | "ROLE" => ddl(Some(Danger::Privileges)),
        "INSTANCE" => unrecognized(),
        "EVENT" => with_event_body(ddl(None), ws, i, judge),
        "TABLE" => {
            let named = name_at(ws, i + 1 + if_not_exists(ws, i + 1));
            let after = named.as_ref().map_or(ws.len(), |(_, next)| *next);
            // `CREATE TABLE … [AS] SELECT` (or `TABLE`, `VALUES`, `WITH`, in parentheses or not)
            // copies rows.
            let copies = (after..ws.len()).any(|j| {
                ws[j].depth == 0 && (["SELECT", "WITH", "VALUES", "TABLE"].iter().any(|k| ws[j].is(k)))
                    || (ws[j].kind == Tok::LParen
                        && ws[j].depth == 0
                        && ws.get(j + 1).is_some_and(|w| w.is("SELECT") || w.is("WITH")))
            });
            Risk { writes: copies, target: named.map(|(n, _)| n), implicit_commit: !temporary, ..Risk::of(Class::Ddl) }
        }
        _ => ddl(None),
    }
}

/// An event's body (after its `DO`, from `from` on) runs later on its own, at once for one
/// scheduled `AT CURRENT_TIMESTAMP`: a statement's danger is the event's, and a block
/// (`BEGIN … END`) is code that is not read ([`Danger::Procedural`]).
fn with_event_body(mut risk: Risk, ws: &[W], from: usize, judge: Judge) -> Risk {
    let Some(at) = find_top(ws, from, &["DO"]) else { return risk };
    let body = &ws[at + 1..];
    let first = body.first();
    let block = first.is_some_and(|w| w.is("BEGIN")) || body.get(1).is_some_and(|w| w.is_op(":"));
    // An event cannot create or change an event (MySQL refuses it): not read further.
    let nested = object(body).is_some_and(|i| body[i].is("EVENT"));
    let inner = if nested {
        unrecognized()
    } else if block {
        Risk::danger(Class::Procedural, Danger::Procedural)
    } else {
        statement(body, judge)
    };
    // What the body does beats a name changed.
    if matches!(risk.danger, None | Some(Danger::Rename)) && inner.danger.is_some() {
        risk.danger = inner.danger;
        risk.no_where = inner.no_where;
    }
    risk
}

/// How many words of `IF NOT EXISTS` start at `i` (0 or 3).
fn if_not_exists(ws: &[W], i: usize) -> usize {
    let seq = ["IF", "NOT", "EXISTS"];
    if (0..3).all(|k| ws.get(i + k).is_some_and(|w| w.is(seq[k]))) { 3 } else { 0 }
}

/// `ALTER …`.
fn alter(ws: &[W], judge: Judge) -> Risk {
    let Some(object) = object(ws) else { return unrecognized() };
    match ws[object].up.as_str() {
        "USER" => ddl(Some(Danger::Privileges)),
        "EVENT" => {
            let head = find_top(ws, object, &["DO"]).map_or(ws, |at| &ws[..at]);
            let renames = head.iter().any(|w| w.is("RENAME"));
            with_event_body(ddl(renames.then_some(Danger::Rename)), ws, object, judge)
        }
        "INSTANCE" => maintenance(Some(Danger::ServerCommand)),
        "TABLE" => {
            let mut r = ddl(table_change(ws, object + 1));
            r.target = name_at(ws, object + 1).map(|(n, _)| n);
            r
        }
        _ => {
            let renames = ws.iter().any(|w| w.is("RENAME"));
            ddl(renames.then_some(Danger::Rename))
        }
    }
}

/// The worst change of an `ALTER TABLE`'s clauses (from `from` on), if it is dangerous. Its
/// words are read quoted or not (a quoted one is a syntax error to the server; a column named
/// `drop` asks too).
fn table_change(ws: &[W], from: usize) -> Option<Danger> {
    let keys: Vec<String> = ws.iter().map(|w| if w.is_name() { key(w) } else { String::new() }).collect();
    let word = |i: usize| ws.get(i).filter(|w| w.depth == 0).map_or("", |_| keys[i].as_str());
    let mut found: Option<Danger> = None;
    for (i, w) in ws.iter().enumerate().skip(from) {
        if w.depth != 0 {
            continue;
        }
        let danger = match keys[i].as_str() {
            "DROP" => match word(i + 1) {
                // `ALTER [COLUMN] c DROP DEFAULT`.
                "DEFAULT" => None,
                "INDEX" | "KEY" | "PRIMARY" | "FOREIGN" | "CHECK" | "CONSTRAINT" | "PARTITION" => Some(Danger::Drop),
                _ => Some(Danger::DropColumn),
            },
            "MODIFY" | "CHANGE" => Some(Danger::AlterColumnType),
            "CONVERT" if word(i + 1) == "TO" => Some(Danger::AlterColumnType),
            "RENAME" => Some(Danger::Rename),
            // An engine that keeps no rows.
            "ENGINE" if ws[i + 1..].iter().take(2).any(|w| value_text(w).eq_ignore_ascii_case("BLACKHOLE")) => {
                Some(Danger::Truncate)
            }
            "TRUNCATE" if word(i + 1) == "PARTITION" => Some(Danger::Truncate),
            "DISCARD" | "EXCHANGE" | "REMOVE" if matches!(word(i + 1), "TABLESPACE" | "PARTITION" | "PARTITIONING") => {
                Some(Danger::Drop)
            }
            _ => None,
        };
        // Data lost beats a name changed.
        found = match (found, danger) {
            (Some(Danger::Rename), Some(d)) | (None, Some(d)) => Some(d),
            (f, _) => f,
        };
    }
    found
}

/// `DROP …`.
fn drop(ws: &[W]) -> Risk {
    let word = |i: usize| ws.get(i).map_or("", |w| w.up.as_str());
    if word(1) == "PREPARE" {
        return Risk::session(true);
    }
    let temporary = word(1) == "TEMPORARY";
    let at = if temporary { 2 } else { 1 };
    let target = name_at(ws, at + 1 + if_exists(ws, at + 1)).map(|(n, _)| n);
    Risk { target, implicit_commit: !temporary, ..ddl(Some(Danger::Drop)) }
}

/// How many words of `IF EXISTS` start at `i` (0 or 2).
fn if_exists(ws: &[W], i: usize) -> usize {
    if ws.get(i).is_some_and(|w| w.is("IF")) && ws.get(i + 1).is_some_and(|w| w.is("EXISTS")) { 2 } else { 0 }
}

/// `SET …`.
fn set(ws: &[W]) -> Risk {
    let word = |i: usize| ws.get(i).map_or("", |w| w.up.as_str());
    let scoped = matches!(word(1), "GLOBAL" | "PERSIST" | "PERSIST_ONLY" | "SESSION" | "LOCAL");
    let after_scope = if scoped { 2 } else { 1 };
    if word(after_scope) == "TRANSACTION" {
        if matches!(word(1), "GLOBAL" | "PERSIST" | "PERSIST_ONLY") {
            return maintenance(Some(Danger::ServerCommand));
        }
        // Its characteristics are words: a quoted one is no statement this module knows.
        if ws.iter().any(|w| w.kind == Tok::QuotedIdent) {
            return unrecognized();
        }
        let read_write = ws.windows(2).any(|w| w[0].is("READ") && w[1].is("WRITE"));
        return Risk { read_write, ..Risk::of(Class::Tx) };
    }
    match word(1) {
        "PASSWORD" => return ddl(Some(Danger::Privileges)),
        "DEFAULT" if word(2) == "ROLE" => return ddl(Some(Danger::Privileges)),
        "ROLE" if !ws.iter().any(|w| w.is_op("=")) => return Risk::session(true),
        "RESOURCE" => return maintenance(Some(Danger::ServerCommand)),
        _ => {}
    }
    // A scope keyword holds for the assignments after it that have none of their own. `NAMES`
    // and `CHARACTER SET` may come among the assignments.
    let mut global = false;
    let mut out: Option<Risk> = None;
    for item in split_commas(&ws[1..]) {
        if let Some(scope) = item.first().filter(|w| w.kind != Tok::Variable) {
            match scope.up.as_str() {
                "GLOBAL" | "PERSIST" | "PERSIST_ONLY" => global = true,
                "SESSION" | "LOCAL" => global = false,
                _ => {}
            }
        }
        let charset = item.first().is_some_and(|w| w.is("NAMES") || w.is("CHARACTER") || w.is("CHARSET"));
        let risk = if charset {
            client_charset(item)
        } else if global {
            maintenance(Some(Danger::ServerCommand))
        } else {
            assignment(item)
        };
        out = Some(match out {
            Some(o) => worse(o, risk),
            None => risk,
        });
    }
    out.unwrap_or_else(unrecognized)
}

/// `NAMES x [COLLATE y]`, `CHARACTER SET x`, `CHARSET x` of a `SET`: safe for a UTF-8 character
/// set ([`CLIENT_CHARSETS`]).
fn client_charset(item: &[W]) -> Risk {
    let at = if item[0].is("CHARACTER") { 2 } else { 1 };
    let shaped = match item.get(at..) {
        Some([_]) => at == 1 || item[1].is("SET"),
        Some([_, c, _]) => item[0].is("NAMES") && c.is("COLLATE"),
        _ => false,
    };
    if !shaped {
        return unrecognized();
    }
    let charset = value_text(&item[at]).to_ascii_lowercase();
    if CLIENT_CHARSETS.contains(&charset.as_str()) {
        Risk::session(true)
    } else {
        Risk::danger(Class::Session, Danger::Setting)
    }
}

/// The text of a value token: a string without its quotes, a name, a number.
fn value_text<'a>(w: &W<'a>) -> &'a str {
    match w.kind {
        Tok::Str | Tok::QuotedIdent
            if w.text.len() >= 2 && !w.text.starts_with(['x', 'X', 'b', 'B', 'n', 'N', '$']) =>
        {
            &w.text[1..w.text.len() - 1]
        }
        _ => w.text,
    }
}

/// Whether a `SET` value turns a switch on: `ON`, `1`, `TRUE` (or their string).
fn on(value: &[W]) -> Option<bool> {
    let [w] = value else { return None };
    match value_text(w).to_ascii_lowercase().as_str() {
        "on" | "1" | "true" => Some(true),
        "off" | "0" | "false" => Some(false),
        _ => None,
    }
}

/// The target of one assignment of a `SET` (`[scope] name = value`, `@@scope.name = value`,
/// `@x := value`): the setting's name in lower case (`None`: a user variable, the session's own
/// state), whether its own scope is the server's (`GLOBAL`, `PERSIST`), and its value; `None`:
/// no assignment this module knows.
#[allow(clippy::type_complexity)]
fn target<'c, 'a>(item: &'c [W<'a>]) -> Option<(Option<String>, bool, &'c [W<'a>])> {
    let eq = item.iter().position(|w| w.is_op("="))?;
    let mut target = &item[..eq];
    if target.last().is_some_and(|w| w.is_op(":")) {
        target = &target[..target.len() - 1];
    }
    let value = &item[eq + 1..];
    if value.is_empty() || target.is_empty() {
        return None;
    }
    const SCOPES: [&str; 5] = ["GLOBAL", "PERSIST", "PERSIST_ONLY", "SESSION", "LOCAL"];
    // A variable alone, or a name or names joined by dots after an optional scope: anything else
    // (`SET STATEMENT … FOR …` of MariaDB, …) is no assignment this module knows.
    let (variable, names) = match target.split_first() {
        Some((v, [])) if v.kind == Tok::Variable => (Some(v.text), &target[..0]),
        Some((first, rest)) if SCOPES.iter().any(|k| first.is(k)) => (None, rest),
        _ => (None, target),
    };
    let shaped = variable.is_some()
        || (names.len() % 2 == 1
            && names.iter().enumerate().all(|(k, w)| if k % 2 == 0 { w.is_name() } else { w.kind == Tok::Dot }));
    if !shaped {
        return None;
    }
    let mut global = target.first().is_some_and(|w| ["GLOBAL", "PERSIST", "PERSIST_ONLY"].iter().any(|k| w.is(k)));
    let name = match variable {
        // A user variable: the session's own state.
        Some(v) if !v.starts_with("@@") => return Some((None, global, value)),
        // `@@name`, `@@scope.name` (the lexer keeps the dots in the variable).
        Some(v) => {
            let lower = v.trim_start_matches('@').to_ascii_lowercase();
            match lower.split_once('.') {
                Some((scope @ ("global" | "persist" | "persist_only" | "session" | "local"), name)) => {
                    global = matches!(scope, "global" | "persist" | "persist_only");
                    name.to_string()
                }
                _ => lower,
            }
        }
        None => names.iter().map(|w| w.text).collect::<String>().to_ascii_lowercase(),
    };
    if name.is_empty() || name.starts_with('`') {
        return None;
    }
    Some((Some(name), global, value))
}

/// One assignment of a `SET` (`[scope] name = value`, `@@scope.name = value`, `@x := value`).
fn assignment(item: &[W]) -> Risk {
    let Some((name, global, value)) = target(item) else { return unrecognized() };
    // A user variable: the session's own state.
    let Some(name) = name else { return Risk::session(true) };
    if global {
        return maintenance(Some(Danger::ServerCommand));
    }
    if READ_ONLY_SETTINGS.contains(&name.as_str()) {
        let off = on(value) != Some(true);
        return Risk { read_write: off, ..Risk::session(!off) };
    }
    if name == "autocommit" {
        return Risk { implicit_commit: on(value) != Some(false), ..Risk::of(Class::Tx) };
    }
    if name == "character_set_client"
        && value.len() == 1
        && CLIENT_CHARSETS.contains(&value_text(&value[0]).to_ascii_lowercase().as_str())
    {
        return Risk::session(true);
    }
    if RISKY_SETTINGS.contains(&name.as_str()) {
        return Risk::danger(Class::Session, Danger::Setting);
    }
    Risk::session(SAFE_SETTINGS.contains(&name.as_str()))
}

/// MySQL's settings the app keeps itself, and why (see [`super::session_set`]).
fn owned(name: &str) -> Option<Owner> {
    Some(match name {
        "interactive_timeout" => Owner::Interactive,
        "transaction_read_only" | "tx_read_only" => Owner::ReadOnly,
        "autocommit" => Owner::Commit,
        "completion_type" => Owner::Completion,
        "sql_select_limit" => Owner::Paging,
        // It sets the connection's character set too.
        "collation_connection" => Owner::Encoding,
        "resultset_metadata" => Owner::Reports,
        n if n.starts_with("session_track_") => Owner::Reports,
        n if n.starts_with("character_set_") => Owner::Encoding,
        _ => return None,
    })
}

/// Whether MySQL statement `sql` may be a session's start-up setting ([`super::session_set`]):
/// one `SET` of session settings or user variables, or `SET SESSION TRANSACTION …`, read in
/// every sql mode that changes how text is read (`ANSI_QUOTES`, `NO_BACKSLASH_ESCAPES`, both,
/// neither: the session's mode is not known yet), as on MySQL and on MariaDB (nor is the
/// server: [`NOT_ON_MARIADB`]). What any reading refuses is refused, and so is
/// a text the readings take for different settings (`SET @x = 'a\', @@global.y = 1 -- '`).
///
/// Before the session has said which server it is (MySQL or MariaDB), a statement either
/// engine takes is taken, as both would be judged ([`session_set_on_server`] judges it again,
/// on the engine's own lists, before it is sent): a call of a function only one of them has
/// (`BIN_TO_UUID`, MySQL's) is not refused for the other's sake.
pub fn session_set(sql: &str) -> Result<SessionSet, SetProblem> {
    let both = session_set_by(sql, |m| vec![Judge::mysql(m), Judge::mariadb(m)]);
    if both.is_ok() {
        return both;
    }
    session_set_by(sql, |m| vec![Judge::mysql(m)])
        .or_else(|_| session_set_by(sql, |m| vec![Judge::mariadb(m)]))
        .or(both)
}

/// [`session_set`] on the server a session reached: MariaDB's lists (`mariadb`) or MySQL's, and
/// both where the server's reports disagree on which it is (`judged`).
pub fn session_set_on_server(sql: &str, mariadb: bool, judged: Judged) -> Result<SessionSet, SetProblem> {
    let judge = |m: MySqlMode| if mariadb { Judge::mariadb(m) } else { Judge::mysql(m) }.judged(judged);
    session_set_by(sql, |m| vec![judge(m)])
}

/// [`session_set`] with each mode read on the lists `judges` gives.
fn session_set_by(sql: &str, judges: impl Fn(MySqlMode) -> Vec<Judge>) -> Result<SessionSet, SetProblem> {
    let d = MySqlMode::default();
    let modes = [
        d,
        MySqlMode { ansi_quotes: true, ..d },
        MySqlMode { no_backslash_escapes: true, ..d },
        MySqlMode { ansi_quotes: true, no_backslash_escapes: true, ..d },
    ];
    // Each mode on the lists `judges` gives (one engine's, or both where it is not known).
    let read = |sql: &str| {
        let engines = modes.iter().flat_map(|m| judges(*m));
        engines.map(|j| classify(sql, j)).reduce(worse).unwrap_or_else(unrecognized)
    };
    let risk = read(sql);
    let shapes = guarded(
        || vec![Err(SetProblem::Unread)],
        || modes.iter().map(|m| set_shape(sql, Judge::mysql(*m))).collect::<Vec<_>>(),
    );
    if let Some(Err(p)) = shapes.iter().find(|s| s.is_err()) {
        return Err(p.clone());
    }
    if shapes.windows(2).any(|w| w[0] != w[1]) {
        return Err(SetProblem::ModeDependent);
    }
    // `sql_mode` asks when typed, but a session may start with it (the classifier then reads
    // the session in that mode): only when nothing else of the statement asks.
    match super::session_set::judge(&risk) {
        Err(SetProblem::Asks) if super::session_set::judge(&read(&without_sql_mode(sql))).is_ok() => {}
        judged => judged?,
    }
    let settings = shapes.into_iter().next().and_then(Result::ok).unwrap_or_default();
    let settings: Vec<(String, String)> =
        settings.into_iter().filter_map(|(name, value)| Some((name?, value))).collect();
    // The app's idle timer follows the session's `wait_timeout`: only a value it reads.
    let seconds = |v: &str| {
        v.len() <= 12
            && v.bytes().all(|b| b.is_ascii_digit())
            && v.parse::<u64>().is_ok_and(|n| (1..=31_536_000).contains(&n))
    };
    if settings.iter().any(|(n, v)| n == "wait_timeout" && !seconds(v)) {
        return Err(SetProblem::IdleValue);
    }
    Ok(SessionSet { risk, per_transaction: None, settings })
}

/// `sql` with each name of `sql_mode` (`sql_mode`, `` `sql_mode` ``, `@@[scope.]sql_mode`) in
/// place of `sql_notes`, a setting that does not ask: what else of it asks, read as
/// [`session_set`] reads it.
fn without_sql_mode(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    for t in lex_in(sql, Dialect::MySql(MySqlMode::default())) {
        let text = &sql[t.start..t.end];
        let lower = text.to_ascii_lowercase();
        let renamed = match t.kind {
            Tok::Ident | Tok::Keyword if lower == "sql_mode" => Some("sql_notes".to_string()),
            Tok::QuotedIdent if lower == "`sql_mode`" => Some("`sql_notes`".to_string()),
            Tok::Variable if lower == "@@sql_mode" || (lower.starts_with("@@") && lower.ends_with(".sql_mode")) => {
                Some(format!("{}sql_notes", &text[..text.len() - "sql_mode".len()]))
            }
            _ => None,
        };
        out.push_str(renamed.as_deref().unwrap_or(text));
    }
    out
}

/// [`session_set`]'s check of the statement's form as `judge` reads it: what it sets, in order
/// (the settings' names, `None` for a user variable, with each value's text).
#[allow(clippy::type_complexity)]
fn set_shape(sql: &str, judge: Judge) -> Result<Vec<(Option<String>, String)>, SetProblem> {
    let (stmts, _) = statements(sql, judge).map_err(|_| SetProblem::Unread)?;
    let [ws] = stmts.as_slice() else { return Err(SetProblem::NotOne) };
    if !ws.first().is_some_and(|w| w.is("SET")) {
        return Err(SetProblem::NotSet);
    }
    // `SET` is reserved: another one is the next statement, with no `;` before it (the server
    // refuses the text, so it is never one setting).
    if ws[1..].iter().any(|w| w.is("SET")) {
        return Err(SetProblem::NotOne);
    }
    let word = |i: usize| ws.get(i).map_or("", |w| w.up.as_str());
    let scoped = matches!(word(1), "GLOBAL" | "PERSIST" | "PERSIST_ONLY" | "SESSION" | "LOCAL");
    if word(if scoped { 2 } else { 1 }) == "TRANSACTION" {
        // A plain `SET TRANSACTION` is the next transaction's only; `GLOBAL` the server's.
        if !matches!(word(1), "SESSION" | "LOCAL") {
            return Err(SetProblem::NotSet);
        }
        if ws.windows(2).any(|w| w[0].is("READ") && (w[1].is("ONLY") || w[1].is("WRITE"))) {
            return Err(SetProblem::AppOwned { name: "transaction_read_only".into(), owner: Owner::ReadOnly });
        }
        return Ok(vec![(Some("transaction".into()), ws.iter().map(|w| w.text).collect())]);
    }
    if matches!(word(1), "PASSWORD" | "DEFAULT" | "ROLE" | "RESOURCE" | "STATEMENT") {
        return Err(SetProblem::NotSet);
    }
    // A scope keyword holds for the assignments after it that have none of their own.
    let mut server = false;
    let mut out = Vec::new();
    for item in split_commas(&ws[1..]) {
        if let Some(scope) = item.first().filter(|w| w.kind != Tok::Variable) {
            match scope.up.as_str() {
                "GLOBAL" | "PERSIST" | "PERSIST_ONLY" => server = true,
                "SESSION" | "LOCAL" => server = false,
                _ => {}
            }
        }
        if let Some(w) = item.first().filter(|w| w.is("NAMES") || w.is("CHARACTER") || w.is("CHARSET")) {
            return Err(SetProblem::AppOwned { name: w.up.to_ascii_lowercase(), owner: Owner::Encoding });
        }
        // A quoted name (`` `lock_wait_timeout` ``) is the setting of that name.
        let Some((name, global, value)) = target(item).or_else(|| quoted_target(item)) else {
            return Err(SetProblem::NotSet);
        };
        if server || global {
            return Err(SetProblem::NotSet);
        }
        if let Some(owner) = name.as_deref().and_then(owned) {
            return Err(SetProblem::AppOwned { name: name.unwrap_or_default(), owner });
        }
        // `SET @@transaction_isolation = …` without a scope: the next transaction only.
        let bare =
            item.first().is_some_and(|w| w.kind == Tok::Variable && w.text.starts_with("@@") && !w.text.contains('.'));
        if let Some(n) = name.as_deref().filter(|n| bare && matches!(*n, "transaction_isolation" | "tx_isolation")) {
            return Err(SetProblem::TransactionOnly { name: n.to_string() });
        }
        out.push((name, value.iter().map(|w| w.text).collect::<Vec<_>>().join(" ")));
    }
    Ok(out)
}

/// The target of an assignment whose name is quoted (`` `name` = value ``, `` SESSION `name` =
/// value ``), which [`target`] does not take: the name unquoted, lower case.
#[allow(clippy::type_complexity)]
fn quoted_target<'c, 'a>(item: &'c [W<'a>]) -> Option<(Option<String>, bool, &'c [W<'a>])> {
    let eq = item.iter().position(|w| w.is_op("="))?;
    let target = match &item[..eq] {
        [scope, name] if scope.is("SESSION") || scope.is("LOCAL") => name,
        [name] => name,
        _ => return None,
    };
    if target.kind != Tok::QuotedIdent || eq + 1 >= item.len() {
        return None;
    }
    Some((Some(unquote(target.text).to_ascii_lowercase()), false, &item[eq + 1..]))
}

/// Whether the app may run `sql` again (to fetch a later page) or count its rows, as far as its
/// text tells: one query on the allowlist of reads, with no `INTO`, no locking clause, no
/// variable (but the session's time zone where a filter on a `TIMESTAMP` reads it,
/// [`zone_reads`]), no call of a function that is not a built-in or that is [`VOLATILE`], and
/// no name in a schema of the server's own (`performance_schema`, `information_schema`, `sys`,
/// `mysql`, whose rows change on their own), in every sql mode that reads it differently
/// ([`readings`]).
/// What only the server can tell (whether a name it reads is a view, whose query may call
/// anything) is for the driver to ask before it runs it again, with the names of [`names`].
pub fn repeatable(sql: &str, judge: Judge) -> Result<(), NotRepeatable> {
    names(sql, judge).map(|_| ())
}

/// The schemas of the server's own.
const SYSTEM_SCHEMAS: &[&str] = &["information_schema", "mysql", "performance_schema", "sys"];

/// [`repeatable`], with every name the statement writes (each table, column, alias or schema,
/// as written, qualified ones joined with `.`): a superset of the tables and views it reads.
pub fn names(sql: &str, judge: Judge) -> Result<Vec<String>, NotRepeatable> {
    if judge.mode.foreign_charset {
        return Err(NotRepeatable::Unreadable);
    }
    guarded(
        || Err(NotRepeatable::Unreadable),
        || {
            let mut all: Vec<String> = Vec::new();
            for m in readings(sql, judge) {
                match names_as(sql, m) {
                    None if m.mode == judge.mode => return Err(NotRepeatable::Unreadable),
                    // Another mode that reads the text as a syntax error: no way it runs so.
                    None => {}
                    Some(Err(why)) => return Err(why),
                    Some(Ok(names)) => {
                        for name in names {
                            if !all.contains(&name) {
                                all.push(name);
                            }
                        }
                    }
                }
            }
            Ok(all)
        },
    )
}

/// Every name `sql` writes in any of its statements, in every sql mode that reads it differently
/// (each table, column, alias or schema, as written, qualified ones joined with `.`): a superset of
/// the tables it reads and writes, for a driver to ask the server about. A keyword counts too: many
/// are valid table names unquoted (`transaction`, `view`, `first`). `None` when the text cannot be
/// read in the session's own mode, or no reading gives a name.
pub fn named(sql: &str, judge: Judge) -> Option<Vec<String>> {
    if judge.mode.foreign_charset {
        return None;
    }
    guarded(
        || None,
        || {
            let mut all: Vec<String> = Vec::new();
            for m in readings(sql, judge) {
                let Ok((stmts, _)) = statements(sql, m) else {
                    if m.mode == judge.mode {
                        return None;
                    }
                    continue;
                };
                for ws in &stmts {
                    let mut i = 0;
                    while i < ws.len() {
                        match name_at(ws, i) {
                            Some((name, next)) if ws[i].is_name() => {
                                if !all.contains(&name) {
                                    all.push(name);
                                }
                                i = next;
                            }
                            _ => i += 1,
                        }
                    }
                }
            }
            (!all.is_empty()).then_some(all)
        },
    )
}

/// [`names`] in one sql mode; `None` when the server in that mode would refuse the text as a
/// syntax error.
fn names_as(sql: &str, judge: Judge) -> Option<Result<Vec<String>, NotRepeatable>> {
    Some(match statements(sql, judge) {
        Ok((stmts, hint)) => names_of(&stmts, hint, judge),
        Err(Unread::Syntax) => return None,
        Err(Unread::Risk(r)) if matches!(r.danger, Some(Danger::Unrecognized | Danger::TooComplex)) => {
            Err(NotRepeatable::Unreadable)
        }
        Err(Unread::Risk(_)) => Err(NotRepeatable::Writes),
    })
}

/// [`names_as`] of a text read into statements.
fn names_of(stmts: &[Vec<W>], hint: bool, judge: Judge) -> Result<Vec<String>, NotRepeatable> {
    let [ws] = stmts else { return Err(NotRepeatable::NotOne) };
    let top = ws.first().map(|w| (w.kind, w.up.as_str()));
    let query = starts_query(ws, 0)
        || (top.is_some_and(|(_, w)| w == "WITH") && with_main(ws).is_some_and(|i| starts_query(ws, i)));
    if !query {
        return Err(NotRepeatable::NotSelect);
    }
    let risk = statement(ws, judge);
    match risk.danger {
        Some(Danger::Unrecognized | Danger::TooComplex) => return Err(NotRepeatable::Unreadable),
        Some(_) => return Err(NotRepeatable::Writes),
        None if hint => return Err(NotRepeatable::Writes),
        None => {}
    }
    if risk.class != Class::Read || risk.writes || risk.read_write || risk.explain != Explain::No {
        return Err(NotRepeatable::Writes);
    }
    if risk.runs_code || risk.unchecked_call.is_some() {
        return Err(NotRepeatable::UserFunction);
    }
    if let Some(c) = calls(ws, judge).into_iter().find(|c| VOLATILE.contains(&c.name.as_str())) {
        return Err(NotRepeatable::Volatile(c.name.to_ascii_lowercase()));
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < ws.len() {
        match name_at(ws, i) {
            Some((name, next)) if ws[i].kind == Tok::QuotedIdent || ws[i].kind == Tok::Ident => {
                let schema = if ws[i].kind == Tok::QuotedIdent { unquote(ws[i].text) } else { ws[i].text.to_string() };
                if next > i + 1 && SYSTEM_SCHEMAS.contains(&schema.to_ascii_lowercase().as_str()) {
                    return Err(NotRepeatable::NotATable(name));
                }
                if ws.get(next).is_none_or(|w| w.kind != Tok::LParen) {
                    out.push(name);
                }
                i = next;
            }
            _ => i += 1,
        }
    }
    // Last: the app lets a read of a variable that passes every other check run outside a
    // transaction ([`super::Classifier::tx_step`]).
    let zone = zone_reads(ws);
    if let Some((_, v)) = ws.iter().enumerate().find(|(i, w)| w.kind == Tok::Variable && !zone.contains(i)) {
        return Err(NotRepeatable::Variable(v.text.to_string()));
    }
    Ok(out)
}

/// The session's time zone as a filter on a `TIMESTAMP` reads it
/// (`CONVERT_TZ('2026-11-10 09:30:00', '+00:00', @@session.time_zone)`, so that the same
/// instant is matched in any zone): `@@session.time_zone` (or `@@time_zone`, the same variable
/// in a query) as the last argument of the built-in `CONVERT_TZ`, called by its bare name,
/// whose first two arguments are string literals (`'…'`, or `_utf8mb4` and one). The indices of
/// those variables in `ws`. Run again in the same zone, the call gives the same value; whether
/// the session's zone is still the one a result was read in is for the app to tell
/// ([`reads_zone`]).
fn zone_reads(ws: &[W]) -> Vec<usize> {
    let literal = |i: usize| match ws.get(i) {
        Some(w) if w.kind == Tok::Str => Some(i + 1),
        Some(w) if w.is("_UTF8MB4") => ws.get(i + 1).filter(|s| s.kind == Tok::Str).map(|_| i + 2),
        _ => None,
    };
    let kind = |i: usize, k: Tok| ws.get(i).is_some_and(|w| w.kind == k);
    let mut out = Vec::new();
    for i in 0..ws.len() {
        let bare = i == 0 || ws[i - 1].kind != Tok::Dot;
        if !(bare && ws[i].is("CONVERT_TZ") && kind(i + 1, Tok::LParen)) {
            continue;
        }
        let Some(at) = literal(i + 2).filter(|&a| kind(a, Tok::Comma)) else { continue };
        let Some(at) = literal(at + 1).filter(|&a| kind(a, Tok::Comma)) else { continue };
        let v = at + 1;
        if kind(v, Tok::Variable) && is_zone(ws[v].text) && kind(v + 1, Tok::RParen) {
            out.push(v);
        }
    }
    out
}

/// The session's time zone variable as [`zone_reads`] takes it, in any case.
fn is_zone(text: &str) -> bool {
    text.eq_ignore_ascii_case("@@session.time_zone") || text.eq_ignore_ascii_case("@@time_zone")
}

/// Whether the text of `sql` names the session's time zone variable ([`zone_reads`]) in any sql
/// mode that reads it differently ([`readings`]): run again, it reads the zone the session has
/// then, so its rows are those of the first run only while that zone is the same.
pub fn reads_zone(sql: &str, judge: Judge) -> bool {
    readings(sql, judge)
        .into_iter()
        .any(|m| lex_in(sql, Dialect::MySql(m.mode)).iter().any(|t| t.kind == Tok::Variable && is_zone(t.text(sql))))
}

/// The form of `sql` for [`super::tx_step`] when it is exactly one statement in every sql mode
/// that reads it differently ([`readings`]; one the server would refuse as a syntax error does
/// not count, unless it is `judge`'s own) and the readings agree: one that calls a [`VOLATILE`]
/// built-in (an effect, or a value of the moment: it runs inside the transaction like such a
/// query, also when it only sets a variable), else a query, a `SHOW`, `HELP`, `DESCRIBE`/`DESC`
/// or `EXPLAIN` (a plain read; what it calls and whether it runs anything is in its risk), or
/// something else. `None` otherwise.
pub(super) fn form(sql: &str, judge: Judge) -> Option<super::Form> {
    if judge.mode.foreign_charset {
        return None;
    }
    use super::Form;
    guarded(
        || None,
        || {
            let mut agreed = None;
            for m in readings(sql, judge) {
                let stmts = match statements(sql, m) {
                    Ok((stmts, _)) => stmts,
                    Err(Unread::Syntax) if m.mode != judge.mode => continue,
                    Err(_) => return None,
                };
                let [ws] = stmts.as_slice() else { return None };
                let first = ws.first().map(|w| w.up.as_str());
                let query = starts_query(ws, 0)
                    || (first == Some("WITH") && with_main(ws).is_some_and(|i| starts_query(ws, i)));
                let form = if calls(ws, m).iter().any(|c| VOLATILE.contains(&c.name.as_str())) {
                    Form::Opens
                } else if query {
                    Form::Query
                } else if matches!(first, Some("SHOW" | "HELP" | "DESCRIBE" | "DESC" | "EXPLAIN")) {
                    Form::Plain
                } else {
                    Form::Other
                };
                if agreed.is_some_and(|a| a != form) {
                    return None;
                }
                agreed = Some(form);
            }
            agreed
        },
    )
}

/// Whether the query `sql` sorts its rows at the top (`ORDER BY` outside every parenthesis,
/// once the parentheses around all of it are left out), on every engine `judge` judges for.
pub fn ordered(sql: &str, judge: Judge) -> bool {
    judge.engines().all(|j| ordered_as(sql, j))
}

/// [`ordered`] on one engine.
fn ordered_as(sql: &str, judge: Judge) -> bool {
    guarded(
        || false,
        || {
            let Ok((stmts, _)) = statements(sql, judge) else { return false };
            let [ws] = stmts.as_slice() else { return false };
            let ws = unwrap(ws);
            let depth = ws.first().map_or(0, |w| w.depth);
            ws.windows(2).any(|w| w[0].depth == depth && w[0].is("ORDER") && w[1].is("BY"))
        },
    )
}

/// `sql` without the `;` (and the blanks and comments around it) that end it.
fn without_semicolons(sql: &str, judge: Judge) -> &str {
    let mut end = sql.len();
    for t in lex_in(sql, Dialect::MySql(judge.mode)).into_iter().rev() {
        if t.kind == Tok::Semi && t.text(sql) == ";" {
            end = t.start;
        } else if !t.is_trivia() {
            break;
        }
    }
    sql[..end].trim_end()
}

/// The query that counts the rows of `sql` when the user asks: `SELECT COUNT(*) FROM (<sql>)
/// AS datarig_count`, for a statement on the allowlist ([`repeatable`]). The statement goes on
/// lines of its own, so a trailing `#` or `--` comment ends before the closing parenthesis, and
/// a trailing `;` is left out. The text is read again and must itself be on the allowlist. On
/// several engines, a statement on each one's allowlist whose count each writes the same.
pub fn count_query(sql: &str, judge: Judge) -> Result<String, NotRepeatable> {
    let mut texts = judge.engines().map(|j| count_query_as(sql, j));
    let first = texts.next().unwrap_or(Err(NotRepeatable::Unreadable))?;
    for text in texts {
        if text? != first {
            return Err(NotRepeatable::Unreadable);
        }
    }
    Ok(first)
}

/// [`count_query`] on one engine.
fn count_query_as(sql: &str, judge: Judge) -> Result<String, NotRepeatable> {
    repeatable(sql, judge)?;
    let text = format!("SELECT COUNT(*) FROM (\n{}\n) AS datarig_count", without_semicolons(sql, judge));
    repeatable(&text, judge)?;
    Ok(text)
}

#[cfg(test)]
mod tests;
