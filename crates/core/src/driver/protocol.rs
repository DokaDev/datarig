//! Messages between the UI and a driver [`Session`](super::Session): commands go in on the
//! session's channels, progress and results come back as [`DbEvent`]s.

use super::ddl::{DdlObject, DdlSource, ObjectKind};
use super::import::{ImportFacts, ImportFailure, ImportPlan, ImportRows, KeyQuestions};
use super::keys::{KeyCatalog, OrderKeys};
use super::structure::{RelationStats, TableStructure};
use crate::engine::ServerFacts;
use crate::fault::Fault;
use crate::query::GROUP_VALUES;
use crate::sql::complete::Catalog;
use crate::sql::risk::repeat::NotRepeatable;
use crate::tls::{Encryption, TlsProblem};
use crate::transport::DialError;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

/// How long a count or an estimate of the app's own ([`DbCommand::Count`] with a `limit`,
/// [`DbCommand::Estimate`]) waits for a lock another session holds or asked for before the
/// server gives up ([`DbError::LockTimeout`]) on PostgreSQL: as long as a lookup of the metadata
/// session. MySQL's waits 1 s, the shortest it takes (the session's own wait is not read on
/// the way, and the app's is never longer than it).
pub const COUNT_LOCK_WAIT: Duration = Duration::from_secs(2);

/// How long the server may plan an estimate ([`DbCommand::Estimate`]) before it stops it
/// ([`DbError::TimedOut`]).
pub const ESTIMATE_LIMIT: Duration = Duration::from_secs(5);

/// The tables and views of a schema (`DbCommand::LoadObjects`), by name, each list sorted.
/// Materialized views are listed with the views and named again in `materialized` (the
/// explorer draws them with an icon of their own). `stats` has the estimates of each relation
/// with storage (tables, partitioned tables, materialized views), by name, read with the list:
/// a view or a foreign table has none, nor do the objects of a driver that does not read them.
/// `changing` counts the objects of the schema left out of the lists because another session's
/// schema change not committed yet holds them (SQL Server): their names are never read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchemaObjects {
    pub tables: Vec<String>,
    pub views: Vec<String>,
    pub materialized: BTreeSet<String>,
    pub stats: BTreeMap<String, RelationStats>,
    pub changing: Changing,
}

/// A stored procedure or function of a schema.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Routine {
    pub name: String,
    /// Its arguments and result, where a schema may have several routines of one name
    /// (PostgreSQL); `None`: they were not read, as the name alone tells it.
    pub signature: Option<Signature>,
    /// The extension it belongs to, if one.
    pub extension: Option<String>,
}

/// A routine's arguments and result, as the server writes them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signature {
    /// The types of its input arguments, as the session's search path writes them: what tells
    /// overloads apart.
    pub types: Vec<String>,
    /// The same types, each `schema.type` whatever the path: what [`super::ddl::DdlObject::Routine`]
    /// asks by.
    pub args: Vec<String>,
    /// All its arguments with their modes and names (`IN ferry integer, OUT name text`).
    pub arguments: String,
    /// What it returns; `None` for a procedure.
    pub result: Option<String>,
}

/// The procedures and functions of a schema whose definition the driver reads
/// (`DbCommand::LoadRoutines`), each list by name, those of extensions after the schema's own.
/// `changing` counts those left out of the lists because another session's schema change not
/// committed yet holds them, as [`SchemaObjects::changing`] does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchemaRoutines {
    pub procedures: Vec<Routine>,
    pub functions: Vec<Routine>,
    pub changing: ChangingRoutines,
}

/// How many procedures and functions of a schema another session's schema change holds, not
/// listed ([`SchemaRoutines::changing`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChangingRoutines {
    pub procedures: usize,
    pub functions: usize,
}

/// How many tables and views of a schema another session's schema change holds, not listed
/// ([`SchemaObjects::changing`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changing {
    pub tables: usize,
    pub views: usize,
}

impl From<(Vec<String>, Vec<String>)> for SchemaObjects {
    /// Tables and views, none of them materialized, without estimates.
    fn from((tables, views): (Vec<String>, Vec<String>)) -> Self {
        Self { tables, views, ..Self::default() }
    }
}

/// A server's error message: the text shown as it is, and what the server told besides it.
/// It reads as its text (`Deref` to `str`, `Display`), and its `Debug` is the text's alone
/// when nothing else is known.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ServerMessage {
    /// The text as the UI shows it (severity, text, detail).
    pub text: String,
    /// Where in the statement as sent the error is: a 1-based count of characters (not bytes),
    /// as PostgreSQL reports it. `None` when the server did not say, or pointed into a query of
    /// its own (a function body's).
    pub position: Option<u32>,
    /// The server's suggestion of what to do about it.
    pub hint: Option<String>,
    /// The code of the error, where the text does not have it (PostgreSQL's SQLSTATE).
    pub code: Option<String>,
}

impl ServerMessage {
    /// The byte offset in `statement` of the character at the 1-based `position`, for slicing
    /// it: `None` when the position is 0 or past its last character.
    pub fn byte_offset(statement: &str, position: u32) -> Option<usize> {
        let nth = usize::try_from(position).ok()?.checked_sub(1)?;
        statement.char_indices().nth(nth).map(|(at, _)| at)
    }
}

impl std::ops::Deref for ServerMessage {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl std::fmt::Display for ServerMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::fmt::Debug for ServerMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.position.is_none() && self.hint.is_none() {
            return self.text.fmt(f);
        }
        f.debug_struct("ServerMessage")
            .field("text", &self.text)
            .field("position", &self.position)
            .field("hint", &self.hint)
            .finish()
    }
}

impl From<String> for ServerMessage {
    fn from(text: String) -> Self {
        Self { text, ..Self::default() }
    }
}

impl From<&str> for ServerMessage {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl From<ServerMessage> for String {
    fn from(m: ServerMessage) -> Self {
        m.text
    }
}

/// A fact of a server that shows a login may write ([`DbError::ReadOnlyWrites`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteFact {
    /// A server permission that is not a read's.
    ServerPermission,
    /// A server role other than `public`.
    ServerRole,
    /// A grant on a login, a server role or an endpoint (but `CONNECT` on an endpoint).
    ServerGrant,
    /// A linked server: what a login may do through one is not shown to it.
    LinkedServer,
    /// A database whose access the server does not say.
    DatabaseAccessUnknown,
    /// The databases the login may open are not all shown to it (`VIEW ANY DATABASE` is not
    /// held), so not all could be checked.
    DatabasesHidden,
    /// A database permission that is not a read's.
    DatabasePermission,
    /// A fixed database role that writes or administers.
    DatabaseRole,
    /// A grant on a schema, an object, a type, a role, … that is not a read's.
    Grant,
    /// Something the login owns.
    Owned,
}

impl WriteFact {
    /// The fact as the app words it in a log line.
    pub fn raw(self) -> &'static str {
        match self {
            WriteFact::ServerPermission => "server permission",
            WriteFact::ServerRole => "server role",
            WriteFact::ServerGrant => "server grant",
            WriteFact::LinkedServer => "linked server",
            WriteFact::DatabaseAccessUnknown => "database whose access is not known",
            WriteFact::DatabasesHidden => "databases hidden without",
            WriteFact::DatabasePermission => "database permission",
            WriteFact::DatabaseRole => "database role",
            WriteFact::Grant => "grant",
            WriteFact::Owned => "owned",
        }
    }
}

/// Why a database operation failed. Only the server's own message is text to show as it is
/// (it is data); everything else is a kind the UI words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DbError {
    /// The server's message (severity, text, detail), and where in the statement it points.
    Server(ServerMessage),
    /// The server closed the connection.
    Closed,
    /// The server did not answer within this time.
    NoAnswer(Duration),
    /// The server was asked to stop a statement, and then sent nothing for this time: the session was
    /// closed from this side.
    StopNoAnswer(Duration),
    /// The server was asked to stop a statement, and still sent its rows after this time: the session was
    /// closed from this side.
    StopEndless(Duration),
    /// The connection settings cannot be used (a DSN that does not parse, …).
    Settings(Fault),
    /// Reaching or talking to the server failed (network, TLS, protocol, the client's own
    /// checks); an io kind when the cause is one.
    Connection(Fault),
    /// The transport the session reaches the server through (a tunnel) did not give it a
    /// connection.
    Transport(DialError),
    /// Nothing was opened, as the config file does not say any more what this process goes by, or cannot
    /// be read ([`crate::config::look`]).
    Config(Box<crate::config::look::Refused>),
    /// The session does not do this (a statement sent to the metadata session).
    NotSupported,
    /// The driver of the profile's engine does not open connections yet: nothing was opened.
    NotBuilt,
    /// A statement would move the session to another database (SQL Server's `USE`): the app's
    /// view of the session (its catalogue, keys, table tabs and row edits) would no longer be
    /// the server's. Nothing of the run was sent; another database is chosen for the tab
    /// instead.
    UseRefused,
    /// A read-only profile's session did not open: the server's facts show its login may write
    /// (SQL Server: [`WriteFact`], what it names, and the database it is in, if one). Nothing of
    /// the user's was sent.
    ReadOnlyWrites { fact: WriteFact, what: String, database: Option<String> },
    /// A read-only profile's session did not open: the facts that would prove its login can write
    /// nothing could not be read (the server's message, or what was missing).
    ReadOnlyUnchecked(String),
    /// A read-only profile's session did not open: the server is Azure SQL Database or Managed
    /// Instance, whose permissions the app does not check.
    ReadOnlyAzure,
    /// The server is too old for key metadata (PostgreSQL before 12 has no `attgenerated`).
    ServerTooOld,
    /// A statement expected to return no rows (DML without `RETURNING`: a rule made it return
    /// some) ran and returned more than were read; only this many were, and the rest are gone.
    RowsNotRead(u64),
    /// The statement's table (or anything else its result depends on) changed while it was
    /// being prepared and run, again after it was prepared once more: run it again. For a group
    /// count, its column is not of the type the count was written for (its values could be
    /// long, or the answer is larger than such a count's: [`GroupBudget`]): written again from
    /// the table's columns as they are now, it may be counted.
    SchemaChanged,
    /// The driver ended the statement without a result (a bug the driver guards against: every
    /// run ends with one result, see the PostgreSQL driver's `Reply`).
    NoResult,
    /// A run of several statements was cancelled between two of them: the rest did not run.
    Cancelled,
    /// A read-only session did not send a statement that asks for a read-write transaction or
    /// turns read-only off (`SET transaction_read_only = off`, `BEGIN READ WRITE`, …): the app
    /// refuses them first; this is the driver's own check.
    ReadWriteRefused,
    /// `COPY … FROM STDIN` or `COPY … TO STDOUT` was not sent: its data would go through the
    /// connection's COPY sub-protocol, which the session does not carry. The app refuses them
    /// first; this is the driver's own check.
    CopyStdio,
    /// A statement with a cap ([`DbCommand::Execute`]'s `max_rows`) that reads the outcome of
    /// the statement before it (MySQL's `ROW_COUNT()`, `FOUND_ROWS()`) was not sent: the row
    /// limit that stops its result at the cap would be that statement, and the limit the session
    /// has would let the server read past the cap.
    CappedOutcome,
    /// A text that could open a dollar quote (`$`, the characters of a tag, `$`, anywhere in
    /// it) was not sent: the session's server says in its greeting that it reads dollar quotes
    /// and in its `VERSION()` line that it does not, or the other way round, so where the
    /// server would end its statements is not known. Nothing of the command was sent.
    DollarQuotesUnknown,
    /// A text holding MariaDB's own executable comment (`/*M! … */`) was not sent: the session's
    /// server is MariaDB, or may be, and datarig does not read what MariaDB runs of such a
    /// comment. `/*! … */` is the form to use. Nothing of the command was sent.
    CommentUnsupported,
    /// The command was judged on fewer engines' rules than the session's server's reports name
    /// (the app judged it before the session said its greeting and `VERSION()` name two
    /// engines): nothing of it was sent. Run again, it is judged anew.
    ReportsChanged,
    /// The command was judged in another dialect than the session's (the app judged it on what
    /// another session of the profile said: another engine, another sql mode), and the session's
    /// gives its text another verdict: nothing of it was sent. Run again, it is judged anew.
    JudgedOtherwise,
    /// The command's text holds characters outside ASCII, which the session's client character
    /// set may read otherwise than the app (`sql::dialect::MySqlMode::foreign_charset`): nothing
    /// of it was sent. `reconnect`: the session cannot switch back itself (a read-only profile's,
    /// which refuses the change), a new session can.
    ForeignCharsetText { reconnect: bool },
    /// The session's client character set became one the app does not read during a run (a
    /// statement or code of the server's changed it): the statements after that one were not sent.
    CharsetChangedInRun,
    /// The server started a COPY to or from the client that no request asked for (a `COPY …
    /// TO STDOUT` or `FROM STDIN` the driver's own check missed): the connection was closed, so
    /// the server stopped it.
    CopyStarted,
    /// The server refused a statement because it ran inside a transaction: one that cannot run
    /// in a transaction block (SQLSTATE `25001`: `VACUUM`, `CREATE INDEX CONCURRENTLY`, `CREATE
    /// DATABASE`, …) or a procedure's transaction control (`2D000`, a `COMMIT` in a `CALL`), in a
    /// transaction the driver opened only to set the session's search path (a session whose
    /// path given at connect was not applied, a pooler: [`DbEvent::ContextPerTransaction`]), or
    /// one it opened right before the statement for manual commit ([`TxRule::Manual`], rolled
    /// back since: [`DbEvent::ManualRolledBack`]). The server's message. The same failure in the
    /// user's own block is a plain `Server`.
    NeedsNoTransaction(String),
    /// A statement the app was to run again or count for the user (`Count`, `Resume`) is not
    /// on the allowlist of `sql::risk::repeat`, as the text says or as the server told when it
    /// was asked right before (a view, a function of the user's with the name of a built-in,
    /// …): it was not sent.
    NotRepeatable(NotRepeatable),
    /// A lock another session holds or asked for (an `ALTER TABLE`, a `VACUUM FULL`) was in the
    /// way of a lookup of the metadata session, which never waits for one: it gave up (at once,
    /// after a short `lock_timeout`, or after a few tries less than a second apart). Asking again
    /// later may work.
    Locked,
    /// The object a lookup names does not exist (any more): renamed or dropped since it was
    /// listed, or a name that names nothing.
    NotFound,
    /// The name a lookup was given names more than one object where it was looked up (these
    /// kinds, each once, in order): which one is meant is not known, so none was read.
    Ambiguous(Vec<ObjectKind>),
    /// The object exists, and the server does not show its definition to this user (MySQL
    /// shows a routine's only to its definer, or to a user with `SHOW_ROUTINE` or `SELECT` on
    /// every database).
    DefinitionHidden,
    /// The object exists, and the server gives no text of its definition (SQL Server: one made
    /// `WITH ENCRYPTION`, or a user without `VIEW DEFINITION` on it).
    DefinitionNotGiven,
    /// A table's DDL was not written: one of its foreign keys references a table this user may
    /// not see (SQL Server lists the key without that table's name and columns), and the DDL
    /// without the key would be another table's.
    ReferenceHidden,
    /// A name the user typed to look up is not one (MySQL: `name` or `database.name`, each part
    /// bare or quoted).
    NotAName,
    /// A name the user typed has no database to be looked up in: the session has none.
    NoDatabase,
    /// The name names an object of a kind the driver does not read the DDL of (the server's word
    /// for it, MariaDB's `PACKAGE`).
    KindUnsupported(String),
    /// The server's version is older than the driver supports: `server` is what it is
    /// (`MySQL 5.7.44`), `needed` the oldest version the driver works with (`MySQL 8.0`).
    VersionUnsupported { server: String, needed: String },
    /// The monitor does not read this kind of server at any version: `server` is what it is
    /// (`MariaDB 11.4.13`).
    MonitorUnsupported(String),
    /// The login sees only its own session on this server (SQL Server), so the monitor would show
    /// nothing of the others: the permission that shows them.
    MonitorNeeds(&'static str),
    /// A MySQL-family server's answer to `VERSION()` confirms no engine (no row, `NULL`, not
    /// text, or blank): `greeting` is what the greeting says. Nothing but the version read ran on
    /// the session.
    EngineUnconfirmed { greeting: String },
    /// The server accepts only encrypted connections (MySQL's `require_secure_transport`), and
    /// the profile's TLS mode is off.
    TlsRequired,
    /// A TLS connection could not be made (or its settings cannot be used).
    Tls(TlsProblem),
    /// The server asked for an authentication method the driver does not have (its name).
    AuthUnsupported(String),
    /// MySQL's server refused the login (`ER_ACCESS_DENIED_ERROR`): a wrong user or password,
    /// or an account that requires TLS (`REQUIRE SSL`) on a connection without it. The
    /// server's message.
    AccessDenied(String),
    /// The server asked for a password and the connection had none to give (a profile with no
    /// saved password): it did not log in. PostgreSQL's client says so itself, before it sends
    /// any; MySQL's and SQL Server's servers refuse such a login with their own message
    /// ([`DbError::AccessDenied`]).
    PasswordNeeded,
    /// A MySQL login needed the server's public key to send the password, the profile names no
    /// key file, and the driver did not ask the server for it: the connection goes directly to
    /// another machine, unencrypted, so the key could come from anyone in between (see
    /// `ConnectionConfig::allow_public_key_retrieval`). Nothing about the password was sent.
    KeyRetrievalRefused,
    /// The profile's server public key file (its path, as the profile names it) cannot be
    /// used: unreadable (`Some`, why), or not an RSA public key in PEM of 2048 bits or more.
    ServerKeyFile { path: String, fault: Option<Fault> },
    /// The profile's server public key file is a relative path (its path): it must be absolute
    /// or start with `~/`, so it does not depend on the directory datarig was started in.
    ServerKeyPathRelative(String),
    /// The database file a profile names (its path, as written) was not opened, and why: a
    /// path that cannot be one, or no regular file there. Nothing was created.
    DatabaseFile { path: String, refused: crate::profile::file::Refused },
    /// SQLite: the file holds a transaction that a program left unfinished as it ended (its
    /// rollback journal is still beside the file). The library undoes it as the file is opened
    /// for writing; this one was opened read-only (a read-only profile's session, a connection
    /// test), or the file or its folder may not be written, so it cannot be read.
    UnfinishedTransaction,
    /// SQLite: what was to be committed ended with this error of the file: the library says that
    /// the transaction is over, not whether it was kept. The connection goes on.
    WriteUnknown(String),
    /// SQLite: the path of the session's file leads to another file now, or to none. Nothing was
    /// written or committed for it (a transaction stays as it was); `committed`: it was, into the
    /// file that the path led to before.
    FileAstray { astray: crate::held::Astray, committed: bool },
    /// SQLite: the file was not opened, as files of the one that was at its path before lie beside
    /// it ([`crate::held::left_beside`]): the library would write the old rows over it.
    OldFilesBeside(crate::held::Astray),
    /// SQLite: another connection changed the file after the open transaction's first read, so
    /// the transaction reads an older state and can no longer write. It did not wait for a lock,
    /// and waiting does not help: only ending the transaction does.
    FileChanged,
    /// SQLite: the table `pragma_busy_timeout` was read. The session waits for a lock by itself, so
    /// the table would say 0; `PRAGMA busy_timeout` says the time.
    WaitTable,
    /// A MySQL login would encrypt the password with the server's RSA public key, and the
    /// password is too long for that key: `max` bytes at most (UTF-8; 213 with a 2048-bit key,
    /// RSA-OAEP's limit less the zero byte the client ends it with). Nothing about the password
    /// was sent.
    PasswordTooLong { max: usize },
    /// The server's public key a MySQL login would encrypt the password with (the one the
    /// server sent when asked) is not an RSA public key in PEM of 2048 bits or more. Nothing
    /// about the password was sent.
    ServerKeyInvalid,
    /// A read-only session stopped being read-only on the server (a statement turned it off
    /// or opened a read-write transaction, which the app refuses to send): the session rolled
    /// back and closed.
    ReadOnlyLost,
    /// The server did not stop the statement the session runs when asked to (by the user's
    /// cancel, or by the session itself stopping a result it holds), for this reason: the
    /// session closed its connection instead of reading the rest of the result. Whether the
    /// statement stopped is not known: it may run on (and, outside a transaction block, commit
    /// what it does); the user's open transaction is rolled back once the server ends the
    /// session.
    CancelNotTaken(CancelFailure),
    /// MySQL: a request to stop the session's statement was not sent, as the server the
    /// connection to send it on reached could not confirm that the id it would name is this
    /// session's own (by the marker each of the driver's connections carries): the
    /// `performance_schema` is off or not readable (MariaDB's default is off), the marker was not
    /// recorded, the two connections are seen as from different client addresses, or the route
    /// goes through a proxy or a load balancer. Comes as [`CancelFailure::NotSent`]'s reason.
    CancelUnconfirmed,
    /// [`DbCommand::EndTx`] found no transaction block open on the session: nothing was sent.
    NoTransaction,
    /// The server answered the transaction the driver opened for a statement
    /// ([`TxRule::Manual`]) without one open: the statement was not sent (run without a
    /// transaction, it could not be rolled back).
    TxNotOpened,
    /// The connection ended while a `COMMIT` ([`DbCommand::EndTx`] with `commit`) was on its
    /// way or being carried out: whether the server committed is not known (a server may commit
    /// and lose the connection before it answers). [`DbEvent::Lost`] follows with why.
    CommitUnknown,
    /// The `COMMIT` (`commit`) or `ROLLBACK` of [`DbCommand::EndTx`] was stopped by a cancel
    /// (PostgreSQL can deliver one cancel's signal twice, so a second one may land on the next
    /// statement): it did not run, and the transaction is still open, aborted, until it is
    /// rolled back again.
    TxEndStopped { commit: bool },
    /// The `COMMIT` or `ROLLBACK` of [`DbCommand::EndTx`] was refused (why), and the session says
    /// that the transaction is still open: nothing of it was committed or undone, and it can be
    /// ended again. A refused commit that ended the transaction comes as the error itself; a
    /// refused rollback that did is [`TxOutcome::RolledBack`], as nothing committed it.
    TxStillOpen(Box<DbError>),
    /// The server ended the session because its transaction stayed idle longer than
    /// `idle_in_transaction_session_timeout` (PostgreSQL's SQLSTATE `25P03`; the limit may be
    /// the server's own or the one [`TxRule::Manual`] set for the transaction): the server rolled
    /// the transaction back. The server's message. Comes as [`DbEvent::Lost`]'s reason.
    IdleInTransactionTimeout(String),
    /// A statement waited for a lock another session holds longer than the session's lock wait
    /// limit, and the server cancelled it (PostgreSQL's `lock_timeout`, SQLSTATE `55P03`;
    /// MySQL's `innodb_lock_wait_timeout` / `lock_wait_timeout`, error 1205). The server's
    /// message. The session stays (PostgreSQL: a block it ran in is aborted as by any failure).
    LockTimeout(String),
    /// A statement that takes its locks without waiting (`FOR UPDATE NOWAIT`, `LOCK TABLE …
    /// NOWAIT`) found one another session holds, and failed at once (PostgreSQL's SQLSTATE
    /// `55P03` outside a lock wait; MySQL's error 3572). The server's message.
    LockBusy(String),
    /// The server stopped a statement of the app's own at the time limit the app set for it
    /// (a count's [`DbCommand::Count`] `limit`, an estimate's [`ESTIMATE_LIMIT`]), or at a
    /// shorter one the session had already: the limit that applied. Not a cancel of the user's,
    /// and nothing is known of what it would have answered.
    TimedOut(Duration),
    /// As [`DbError::LockTimeout`], but the statement ran without the session's lock wait limit:
    /// the server connection's own cut it short (PostgreSQL behind a pooler: a statement outside
    /// the transactions that start with the limit, such as `CALL`, `DO` or `VACUUM`). How long it
    /// waited is not the app's to say.
    ServerLockTimeout(String),
    /// The server ended the session because it sat idle longer than the server's idle limit
    /// (PostgreSQL's `idle_session_timeout`, SQLSTATE `57P05`; MySQL's `wait_timeout`, error
    /// 4031). The server's message. Comes as [`DbEvent::Lost`]'s reason.
    IdleSessionTimeout(String),
    /// A statement in a transaction opened for manual commit names a savepoint whose name starts
    /// with `datarig_` (`SAVEPOINT`, `RELEASE`, `ROLLBACK TO`): those are the session's own, and
    /// using one would break how it undoes a failed run. It was not sent.
    ReservedSavepoint,
    /// An Apply ([`DbCommand::ApplyEdits`]) failed, and undoing what its steps did could not be
    /// confirmed (the server refused the rollback): the session closed its connection, so the
    /// server rolls back the transaction, the Apply's changes with the rest of it. Comes as
    /// [`DbEvent::Lost`]'s reason, after the Apply's answer.
    ApplyNotUndone,
    /// MySQL: a step of an Apply ([`DbCommand::ApplyEdits`]) was answered with warnings: the
    /// server changed or dropped part of what was sent (without strict mode a value cut to the
    /// column's length, a character it cannot hold, a date made zero, a member of a SET dropped)
    /// or converted values to compare them. The Apply failed and was undone. What the server
    /// said, `Level Code: Message` each (the first few; none when they could not be read).
    ApplyWarnings(Vec<String>),
    /// MySQL: an Apply failed, and undoing what its steps did was answered with warnings (a
    /// table that does not take part in transactions, such as MyISAM, kept its changes): some
    /// of the changes may be in place.
    ApplyKept,
    /// [`DbCommand::ApplyEdits`]: a step ended the transaction that the Apply runs in (SQL Server: a trigger that
    /// rolls back and begins another one), so what came before it is gone. Nothing of it was kept.
    ApplyTxEnded,
    /// [`DbCommand::ApplyEdits`]: a step left a transaction of its own open in the one that the Apply runs in (SQL
    /// Server: a trigger), which the Apply's commit would end instead. Nothing was kept.
    ApplyTxLeftOpen,
    /// [`DbCommand::ApplyEdits`]: a step committed the transaction that the Apply runs in (SQL Server: a trigger), so
    /// what came before it is kept, though not all was applied.
    ApplyCommitted,
    /// MySQL: the session's `sql_notes` is off (or could not be read), so the server would not
    /// count a note such as a value it rounded in an Apply's step's warnings
    /// ([`DbError::ApplyWarnings`]): the Apply was not sent.
    ApplyNotesOff,
    /// SQL Server: the session's `ANSI_WARNINGS` is off (or could not be read), so the server
    /// would store a value too long for its column cut, without an error or a warning: the
    /// Apply was not sent.
    ApplyAnsiWarningsOff,
    /// SQL Server: the table of an Apply has a trigger now, made after its structure was read
    /// ([`Expect::Triggers`](crate::edit::Expect::Triggers)): the Apply was undone.
    ApplyTriggers,
    /// MySQL: an `EXPLAIN ANALYZE` of a write names tables whose changes a rollback does not undo
    /// (an engine that is not InnoDB, such as MyISAM or MEMORY, or a view, whose tables are not
    /// known), or tables whose triggers may write elsewhere: it was not sent. The tables,
    /// `schema.table (engine)`; none when the text could not be read for its names (an
    /// executable comment, a text too long).
    NotUndoable(Vec<String>),
    /// SQL Server: the plan action's batch was not sent, for why
    /// ([`crate::sql::plan::mssql::Refusal`]): a statement the plan alone would not leave
    /// unrun, a statement `ANALYZE` does not measure, or a write whose changes the rollback may
    /// not undo.
    PlanRefused(crate::sql::plan::mssql::Refusal),
    /// MySQL: an Apply changes one of several rows the same in every column
    /// ([`crate::edit::Step::one`], written with `LIMIT 1`) while the session's binary log takes
    /// statements as they are written (`binlog_format` here; `None` when it could not be read):
    /// a replica replaying the statement may change another of those rows. Nothing was sent.
    StatementLogged(Option<String>),
    /// A statement sent as a plain read ([`TxStep::ReadOnly`]) asks for a read-write transaction
    /// or turns read-only off (`SET TRANSACTION READ WRITE`, `set_config()` of it, …), as the
    /// driver's own check reads it: it was not sent. Send it as [`TxStep::Open`] instead.
    NotAPlainRead,
    /// MySQL: the session's next transaction has settings of its own, or may have (a `SET
    /// TRANSACTION` without `SESSION`, `SET @@transaction_isolation = …`, a procedure or an
    /// executable comment that ran since a transaction last started or ended), which the server
    /// does not report. A read of the app's own outside a transaction (a count, an export, the
    /// allowlist's question) would start a transaction and use them up: it was not sent.
    NextTransactionSet,
    /// MySQL: a read of the app's own would take row locks: a transaction is open and the
    /// session's isolation is `SERIALIZABLE` (InnoDB then reads every row with a shared lock) or
    /// not known. It was not sent.
    LockingRead,
    /// SQL Server: the driver's library could not read text of a code page, so the result failed
    /// (the session stays). Text held in a `sql_variant` is not read so: each such value is
    /// decoded, or marked not decoded, by itself.
    TextNotRead,
    /// SQL Server: a value count of the app's own (the values a filter lists) reads a column
    /// whose values the session's `TEXTSIZE` may have cut ([`ColumnMeta::may_be_cut`]): its
    /// values would be listed and taken as whole, so none is (the session stays).
    ValuesMayBeCut,
    /// SQL Server: a read of the app's own (a count, a value count, an export) is not run while
    /// a transaction is open: an error the server ends the batch for (a conversion error, or any
    /// error under `XACT_ABORT ON`) would roll the whole transaction back, which no savepoint
    /// stops. It was not sent.
    TxWouldRollBack,
    /// MySQL / MariaDB: a peek ([`DbCommand::Peek`]) came while a result of the session is still
    /// being read (its statement runs until it is read to its end): it would wait behind it, so
    /// it was not sent. Read the rest of the result, or run it again, then peek again.
    ResultHeld,
    /// Statement `index` (from 0) of what the query session starts with
    /// ([`super::ConnectOptions::session_sql`]), `statement`, failed: the session was closed
    /// before `Connected`. Why, as the server said it.
    SessionSql { index: usize, statement: String, error: Box<DbError> },
    /// PostgreSQL behind a pooler: a start-up statement changes who the session is (`SET ROLE`,
    /// `SET SESSION AUTHORIZATION`), which cannot hold for the session there (a statement that
    /// runs outside a transaction would run as the login role). Comes as
    /// [`DbError::SessionSql`]'s error; nothing was sent.
    PooledIdentity,
    /// MySQL / MariaDB: a start-up statement the server's own engine does not take as a start-up
    /// setting (checked before it is sent, once the session has said which server it is; the
    /// profile's plan took it for the other engine). Comes as [`DbError::SessionSql`]'s error;
    /// nothing was sent.
    StartupRefused(crate::sql::risk::SetProblem),
    /// MySQL / MariaDB: a start-up statement of a read-only profile the server's own engine
    /// reads as one a read-only session may not run. Comes as [`DbError::SessionSql`]'s error;
    /// nothing was sent.
    StartupReadOnly(crate::sql::risk::ReadOnlyBlock),
}

/// Why a request to stop the running statement did not stop it ([`DbError::CancelNotTaken`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CancelFailure {
    /// The server refused it (the statement runs as another account; MySQL: inside a
    /// `SQL SECURITY DEFINER` routine, where `KILL QUERY` needs `CONNECTION_ADMIN`), and the
    /// statement kept sending rows.
    Refused,
    /// It could not reach the server, for this reason (the connection to send it on did not
    /// open: the network, a tunnel, the login; or no answer in time). What lived in the session
    /// (temporary tables, settings, advisory locks, savepoints) is gone with it too.
    NotSent(Box<DbError>),
    /// The server agreed to stop the statement, and went on sending its rows.
    KeptSending,
    /// It was sent and got no answer within this time: whether the server took it is not known
    /// (it may still be carried out), and the statement runs on meanwhile.
    NotAnswered(Duration),
    /// The statement answered (its outcome was reported) while a request to stop it got no
    /// answer within this time: that request may still be carried out on whatever the
    /// connection would run next, so the session closed its connection once the statement's
    /// answer was read.
    StopPending(Duration),
}

impl DbError {
    /// The raw text (the server's message, or a fault's detail), for matching and the error
    /// log only.
    pub fn raw(&self) -> Cow<'_, str> {
        match self {
            DbError::Server(m) => Cow::Borrowed(&m.text),
            DbError::ReadOnlyWrites { fact, what, database } => Cow::Owned(match database {
                Some(db) => format!("{} {what} in database {db}", fact.raw()),
                None => format!("{} {what}", fact.raw()),
            }),
            DbError::ReadOnlyUnchecked(s) => Cow::Borrowed(s),
            DbError::NeedsNoTransaction(s)
            | DbError::IdleInTransactionTimeout(s)
            | DbError::LockTimeout(s)
            | DbError::LockBusy(s)
            | DbError::ServerLockTimeout(s)
            | DbError::WriteUnknown(s)
            | DbError::IdleSessionTimeout(s) => Cow::Borrowed(s),
            DbError::Settings(f) | DbError::Connection(f) => Cow::Borrowed(&f.detail),
            DbError::Transport(e) => Cow::Borrowed(e.raw()),
            DbError::Config(r) => Cow::Owned(format!("not opened, by the config file: {r:?}")),
            DbError::CancelNotTaken(CancelFailure::NotSent(why)) => why.raw(),
            DbError::SessionSql { error, .. } | DbError::TxStillOpen(error) => error.raw(),
            DbError::ApplyWarnings(w) => Cow::Owned(w.join("; ")),
            DbError::AuthUnsupported(s) | DbError::AccessDenied(s) => Cow::Borrowed(s),
            DbError::Tls(p) => Cow::Borrowed(p.raw()),
            DbError::DatabaseFile { refused, .. } => Cow::Owned(refused.to_string()),
            DbError::FileAstray { astray, .. } | DbError::OldFilesBeside(astray) => Cow::Borrowed(&astray.path),
            DbError::ServerKeyFile { fault, .. } => {
                fault.as_ref().map_or(Cow::Borrowed(""), |f| Cow::Borrowed(&f.detail))
            }
            DbError::Closed
            | DbError::NoAnswer(_)
            | DbError::StopNoAnswer(_)
            | DbError::StopEndless(_)
            | DbError::TimedOut(_)
            | DbError::NotSupported
            | DbError::NotBuilt
            | DbError::UseRefused
            | DbError::ReadOnlyAzure
            | DbError::ServerTooOld
            | DbError::RowsNotRead(_)
            | DbError::SchemaChanged
            | DbError::NoResult
            | DbError::Cancelled
            | DbError::ReadWriteRefused
            | DbError::CopyStdio
            | DbError::CappedOutcome
            | DbError::DollarQuotesUnknown
            | DbError::CommentUnsupported
            | DbError::ReportsChanged
            | DbError::JudgedOtherwise
            | DbError::ForeignCharsetText { .. }
            | DbError::CharsetChangedInRun
            | DbError::CopyStarted
            | DbError::NotRepeatable(_)
            | DbError::Locked
            | DbError::NotFound
            | DbError::Ambiguous(_)
            | DbError::DefinitionHidden
            | DbError::DefinitionNotGiven
            | DbError::ReferenceHidden
            | DbError::NotAName
            | DbError::NoDatabase
            | DbError::KindUnsupported(_)
            | DbError::VersionUnsupported { .. }
            | DbError::MonitorUnsupported(_)
            | DbError::MonitorNeeds(_)
            | DbError::EngineUnconfirmed { .. }
            | DbError::TlsRequired
            | DbError::KeyRetrievalRefused
            | DbError::PasswordNeeded
            | DbError::ServerKeyPathRelative(_)
            | DbError::PasswordTooLong { .. }
            | DbError::ServerKeyInvalid
            | DbError::ReadOnlyLost
            | DbError::NoTransaction
            | DbError::TxNotOpened
            | DbError::CommitUnknown
            | DbError::UnfinishedTransaction
            | DbError::FileChanged
            | DbError::WaitTable
            | DbError::TxEndStopped { .. }
            | DbError::ReservedSavepoint
            | DbError::ApplyNotUndone
            | DbError::ApplyKept
            | DbError::ApplyTxEnded
            | DbError::ApplyTxLeftOpen
            | DbError::ApplyCommitted
            | DbError::ApplyNotesOff
            | DbError::ApplyAnsiWarningsOff
            | DbError::ApplyTriggers
            | DbError::NotUndoable(_)
            | DbError::PlanRefused(_)
            | DbError::StatementLogged(_)
            | DbError::NotAPlainRead
            | DbError::NextTransactionSet
            | DbError::LockingRead
            | DbError::TxWouldRollBack
            | DbError::ResultHeld
            | DbError::TextNotRead
            | DbError::ValuesMayBeCut
            | DbError::CancelUnconfirmed
            | DbError::PooledIdentity
            | DbError::StartupRefused(_)
            | DbError::StartupReadOnly(_)
            | DbError::CancelNotTaken(
                CancelFailure::Refused
                | CancelFailure::KeptSending
                | CancelFailure::NotAnswered(_)
                | CancelFailure::StopPending(_),
            ) => Cow::Borrowed(""),
        }
    }
}

/// Tests write server messages as plain text.
#[cfg(any(test, feature = "test-util"))]
impl From<&str> for DbError {
    fn from(s: &str) -> Self {
        DbError::Server(s.into())
    }
}

#[cfg(any(test, feature = "test-util"))]
impl From<String> for DbError {
    fn from(s: String) -> Self {
        DbError::Server(s.into())
    }
}

/// What happens to a result that has more rows than its first page, outside the user's own
/// transaction block (inside it a result's portal always lives in the block, and ends with it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PagingMode {
    /// The first page comes back and the session keeps nothing open: the server-side cursor and
    /// the transaction it needs end in the same request (so no lock, snapshot or transaction is
    /// left while the user reads), and [`DbEvent::Released`] comes before the page. Past it
    /// the app can only run the statement again (`Resume`).
    #[default]
    NoHold,
    /// The cursor stays open, and with it the transaction that holds it (and the locks its
    /// statement took), until the result is read to its end, `ClosePortal` closes it, or the next
    /// command ends it; `FetchMore` reads the next page from it.
    Hold,
}

/// How the statements of a run (`DbCommand::Execute`) stand to transactions outside a block the
/// session has open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TxRule {
    /// Autocommit: each statement outside a transaction block ends with its own (implicit)
    /// transaction, as the server runs it.
    #[default]
    Auto,
    /// Manual commit: `steps[i]` says how statement `i` stands to a transaction ([`TxStep`]; a
    /// statement past the end of `steps` is [`TxStep::AsIs`]). Right before a statement that is
    /// [`TxStep::Open`] while no transaction block is open on the session at that moment (the
    /// driver's own state, after the statements before it in the run), the driver opens one, in
    /// the same write as the statement ([`DbEvent::ManualBegun`] once the statement succeeded;
    /// when it fails, or the run fails later, the new transaction is rolled back at once:
    /// [`DbEvent::ManualRolledBack`]). The transaction then stays open after the run until the
    /// user ends it ([`DbCommand::EndTx`], or a `COMMIT`/`ROLLBACK` the user runs).
    ///
    /// While a block the driver opened so is open when a run starts, the run goes under a
    /// savepoint of the driver's: a run that fails or is cancelled is undone, and the transaction
    /// stays open with what it held before the run ([`DbEvent::RunRolledBack`]). This holds for
    /// any run in such a block, an [`TxRule::Auto`] one too (a rule changed while the transaction
    /// stays open). A run with transaction control of its own (`COMMIT`, `ROLLBACK`, `SAVEPOINT`,
    /// …) and a block the user opened (`BEGIN`) get none: the server's own rules apply (a failure
    /// aborts the block). Savepoint names starting with `datarig_` are the driver's
    /// ([`DbError::ReservedSavepoint`]). MySQL sets no such savepoint (it would cost a round
    /// trip of its own): a failed statement there is undone by the server alone and the
    /// statements of the run before it keep what they did; the transaction stays open unless the
    /// server rolls all of it back (a deadlock, a lock wait timeout under
    /// `innodb_rollback_on_timeout`: [`DbEvent::TxClosedBy`]).
    ///
    /// `idle_timeout`: the most the server lets the transaction sit idle (PostgreSQL's
    /// `idle_in_transaction_session_timeout`, set for that transaction only, again after a
    /// `COMMIT AND CHAIN`; PostgreSQL 9.6 or later): past it the server ends the session and
    /// rolls back ([`DbError::IdleInTransactionTimeout`]). Less than a second is taken as one
    /// second (a shorter limit could end the transaction between two statements of a run).
    /// `None` leaves the server's setting as it is. MySQL has no such limit and ignores it. The
    /// app sends a limit later than its own rollback of the idle transaction, as a backstop for
    /// when it cannot send that.
    Manual { steps: Vec<TxStep>, idle_timeout: Option<Duration> },
}

/// How a statement of a [`TxRule::Manual`] run stands to a transaction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TxStep {
    /// It may write: when no transaction block is open, the driver opens one right before it,
    /// which stays open for the user to commit or roll back.
    Open,
    /// A plain read, as far as its text tells (a view, a row-level security policy or a function
    /// of the user's with a built-in's name may still hide a write behind it): when no
    /// transaction block is open it runs in a read-only transaction of its own (PostgreSQL:
    /// `BEGIN READ ONLY` where the driver sends `BEGIN`, in the same write), so a write hidden
    /// in it fails (`25006`) instead of being committed by itself. Inside an open block it runs
    /// as it is. Drivers without read-only transactions run it as [`TxStep::AsIs`]. MySQL does
    /// so: a read-only transaction would cost a round trip of its own for every read, so a write
    /// hidden in a read there (a view's stored function) commits by itself.
    ReadOnly,
    /// It runs as it would under [`TxRule::Auto`] (transaction control, session settings,
    /// statements that cannot run in a transaction).
    #[default]
    AsIs,
}

/// How the server ended an open transaction on its own ([`DbEvent::TxClosedBy`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerEnd {
    /// It rolled the whole transaction back as a statement failed (MySQL: a deadlock, `1213`; a
    /// lock wait timeout under `innodb_rollback_on_timeout`). Nothing of it was kept.
    RolledBack,
    /// A statement committed it before running (MySQL's implicit commit: DDL, `BEGIN` inside a
    /// transaction, `LOCK TABLES`, …), also when that statement then failed (`CREATE TABLE` of
    /// a table that exists). What it did was kept.
    Committed,
    /// It ended while a statement that runs code of the server's (a procedure) failed: the code
    /// may have committed it before failing, or the server rolled it back. What it did may or
    /// may not have been kept.
    Unknown,
}

/// How [`DbCommand::EndTx`] ended the transaction ([`DbEvent::TxEnded`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxOutcome {
    /// The server committed it.
    Committed,
    /// The server rolled it back, as asked.
    RolledBack,
    /// A commit was asked for and the server rolled the transaction back instead: it was aborted
    /// (a statement in it failed), and PostgreSQL answers `COMMIT` of an aborted transaction with
    /// `ROLLBACK`. Nothing of it was kept.
    RolledBackInstead,
}

#[derive(Clone, Debug)]
pub enum DbCommand {
    LoadSchemas,
    LoadObjects {
        schema: String,
    },
    /// The procedures and functions of a schema (`Capabilities::routines`): answered with
    /// [`DbEvent::Routines`]. Apart from its tables, which never wait for them, nor fail with
    /// them.
    LoadRoutines {
        schema: String,
    },
    LoadCatalog,
    /// The key constraints of every table (`Capabilities::key_metadata`): answered with
    /// [`DbEvent::Keys`]. Sent again when the schema is refreshed.
    LoadKeys,
    /// The databases of the server the user may connect to (`Capabilities::contexts`):
    /// answered with [`DbEvent::Databases`].
    LoadDatabases,
    /// The kinds of the types `oids` of the metadata session's database (PostgreSQL's
    /// `pg_type.typtype`): answered with [`DbEvent::TypeKinds`]. Asked for the types a result's
    /// columns have that the connection reports as base types but are not built in
    /// ([`super::Dated::Lookup`]).
    LoadTypeKinds {
        oids: Vec<u32>,
    },
    /// The functions of the extensions `extensions` (by name) in the metadata session's
    /// database, and every other function sharing a name with one of theirs (PostgreSQL's
    /// catalog): answered with [`DbEvent::ExtensionFunctions`]. Asked for the extensions a
    /// read-only environment allows (`read_only_extensions`).
    LoadExtensionFunctions {
        extensions: Vec<String>,
    },
    /// The structure of table (or view) `schema.table` (`Capabilities::structure`): answered
    /// with [`DbEvent::Structure`]. Read from the catalog only, never from the table.
    LoadStructure {
        schema: String,
        table: String,
    },
    /// The keys of table `schema.table` that make an order total (`Capabilities::structure`):
    /// answered with [`DbEvent::TableKeys`] of the same `id`. Read from the catalog by name
    /// only, never opening the table nor waiting for a lock on it ([`OrderKeys`]).
    LoadTableKeys {
        id: u64,
        schema: String,
        table: String,
    },
    /// The DDL of `object` (`Capabilities::ddl`): answered with [`DbEvent::Ddl`] of the same
    /// `id`. Read from the catalog only, never waiting for a lock: an object another session
    /// locks (or one of the relations reading its definition would lock) answers
    /// [`DbError::Locked`], with nothing read.
    LoadDdl {
        id: u64,
        object: DdlObject,
    },
    /// The tables of schema `schema` whose rows a read of another table of it reads too: the
    /// partitions of a partitioned table and the children of a table they inherit from
    /// (PostgreSQL's `pg_inherits`, at any depth), each with those tables ([`Children`]).
    /// Answered with [`DbEvent::Children`] of the same `id`. Read from the catalog only, never
    /// opening a table. An engine without such tables answers none.
    LoadChildren {
        id: u64,
        schema: String,
    },
    /// Run statements in order, stopping at the first that fails; the last one's result is
    /// the run's answer (`Page`, `Done` or `Failed`). With more than one statement the
    /// session reports each one's start ([`DbEvent::Started`]) and, before the last, its end
    /// ([`DbEvent::Finished`]); a cancel between two statements stops the rest
    /// ([`DbError::Cancelled`]). A statement's result sets after its first come before its end
    /// ([`DbEvent::SetRows`]). `paging`: what happens to the last statement's result when it
    /// has more rows than a page (outside the user's block). `tx`: whether statements open a
    /// transaction that stays open for the user to commit ([`TxRule`]). `max_rows`: the most
    /// rows the last statement's result shows (`None`: all; at least 1): the driver never reads
    /// a row past them from the server (no row to tell whether more follow once they fit in the
    /// page), and the result ends at that row, `more` false and its portal closed, as if it had
    /// no more rows. Later `FetchMore`s of the result stay within what is left of it.
    Execute {
        id: u64,
        statements: Vec<String>,
        paging: PagingMode,
        tx: TxRule,
        max_rows: Option<u64>,
    },
    /// End the transaction block open on the session (one the user opened, or the driver for
    /// [`TxRule::Manual`]): `COMMIT` when `commit`, else `ROLLBACK`. Answered with exactly one
    /// [`DbEvent::TxEnded`] of the same `id`, or [`DbEvent::Failed`]: no block open
    /// ([`DbError::NoTransaction`], nothing sent), the server refused the commit (a deferred
    /// constraint, a serialization failure: the server rolled back, and the block is closed;
    /// [`DbError::TxStillOpen`] when the block is still open),
    /// or the connection ended meanwhile ([`DbError::CommitUnknown`] for a commit). A result held
    /// open in the block ends first. Sent while a run goes on, it waits for the run's end, as
    /// other commands do. Drivers without [`Capabilities::manual_commit`](super::Capabilities)
    /// answer [`DbError::NotSupported`].
    EndTx {
        id: u64,
        commit: bool,
    },
    FetchMore {
        id: u64,
    },
    /// Stop paging result `id`: close its portal and end the transaction that held it open,
    /// unless that is the user's own block (it stays open). Nothing is reported for the portal;
    /// a transaction that ends is reported as `TxOpen(false)`.
    ClosePortal {
        id: u64,
    },
    /// Count the rows of result `id`: run `sql`, a `SELECT count(*)` the app
    /// made from the result's statement when the user asked (the allowlist of
    /// `sql::risk::repeat`, whose server side is asked first in the same transaction: a
    /// statement it refuses answers [`DbError::NotRepeatable`] and is not sent), and answer
    /// with exactly one [`DbEvent::Counted`]. While a portal is
    /// open, and inside the user's block, it runs in that transaction under a savepoint, so a
    /// failure neither aborts the user's block nor ends the portal; otherwise on its own (a
    /// read-only transaction on a read-only session). A cancel stops it.
    ///
    /// `limit`: how long the server may run it (`None`: no limit). Applied only where it cannot
    /// change anything of the user's session: PostgreSQL outside a transaction block and a
    /// portal (in a read-only transaction of its own whose `SET LOCAL`s end with it, never
    /// longer than a limit the session has already; inside the user's block it runs without
    /// one), MySQL for the statement alone (an optimizer hint; MariaDB's `SET STATEMENT`). A
    /// count the server stopped at the limit answers [`DbError::TimedOut`]; one that waited
    /// longer than [`COUNT_LOCK_WAIT`] (MySQL: 1 s) for a lock another session holds answers
    /// [`DbError::LockTimeout`]. Never 0 rows for either.
    Count {
        id: u64,
        sql: String,
        limit: Option<Duration>,
    },
    /// Count the rows of each value of one column of a table: run `sql`, the app's statement
    /// that groups the rows by the column (`query::group_count`: on the allowlist of
    /// `sql::risk::repeat`, checked again here, whose server side is asked first: a statement it
    /// refuses answers [`DbError::NotRepeatable`] and is not sent), and answer with exactly one
    /// [`DbEvent::GroupCounted`]. It runs, and is bounded by `limit`, exactly as a
    /// [`DbCommand::Count`] is (PostgreSQL in a read-only transaction of its own outside a
    /// transaction block and a portal, else under a savepoint without a limit; MySQL with the
    /// statement's own hints; with autocommit off and no transaction open, in a read-only
    /// transaction of its own at `REPEATABLE READ`), and is refused where reading would take
    /// row locks (MySQL: a transaction open at `SERIALIZABLE` or an isolation not known,
    /// [`DbError::LockingRead`]) or use up the next transaction's settings
    /// ([`DbError::NextTransactionSet`]). Values are decoded as the session decodes a result's
    /// cells. A cancel stops it.
    GroupCount {
        id: u64,
        sql: String,
        limit: Option<Duration>,
    },
    /// The planner's estimate of the rows `sql` (one read of a table, on the allowlist of
    /// `sql::risk::repeat`) returns, without running it: its `EXPLAIN` (never `ANALYZE`) in the
    /// session's plan format, after the allowlist's question to the server. Only while no
    /// transaction is open on the session (no user's block, no portal held): the locks planning
    /// takes end with the read-only transaction of its own it runs in, which waits at most
    /// [`COUNT_LOCK_WAIT`] (MySQL: 1 s) for a lock and [`ESTIMATE_LIMIT`] in all. Answered with exactly one
    /// [`DbEvent::Estimated`]; with a transaction open, or on a server without a plan format the
    /// driver reads, [`DbError::NotSupported`] and nothing is sent. A cancel stops it.
    Estimate {
        id: u64,
        sql: String,
    },
    /// Read up to `max_rows` rows of `sql` beside result `id`'s rows, on the same session, without
    /// touching that result or its paging: a peek at the rows a key of the result links. `sql`
    /// is one plain `SELECT` the app made from the user's result (the allowlist of
    /// `sql::risk::repeat`, checked again here with the server's side asked first, as for a
    /// [`DbCommand::Count`]: anything else answers [`DbError::NotRepeatable`] or
    /// [`DbError::NotSupported`] and is not sent). Answered with exactly one
    /// [`DbEvent::Peeked`] of the same `id`: at most `max_rows` rows, and whether another one
    /// followed them (one more is read to tell, never shown). `max_rows` 0 asks for the columns
    /// alone: whether there are rows need not be said then. A cancel stops it.
    ///
    /// It runs where a count runs, never waiting for a lock longer than [`COUNT_LOCK_WAIT`]
    /// (a shorter wait of the session's own stays; past it [`DbError::LockTimeout`]):
    /// - PostgreSQL: in a read-only transaction of its own, or inside the user's block (or a held
    ///   portal's transaction: the portal goes on paging) under a savepoint rolled back to after
    ///   it, so it sees the block's changes and leaves nothing behind;
    /// - MySQL / MariaDB: inside the user's transaction (its snapshot), refused where a count is
    ///   ([`DbError::LockingRead`], [`DbError::NextTransactionSet`]); while a result of the
    ///   session is still being read it is refused at once ([`DbError::ResultHeld`]);
    /// - SQL Server: on its own, refused while a transaction is open
    ///   ([`DbError::TxWouldRollBack`]);
    /// - SQLite: inside the user's block when one is open, with the session's lock wait.
    Peek {
        id: u64,
        sql: String,
        max_rows: usize,
    },
    /// Ask the server only what it can tell for the allowlist of `sql::risk::repeat` about
    /// `sql` (views, names a user's function or operator shadows, …: `repeat::check_query`),
    /// as before a `Resume` or a `Count`, without running `sql`: answered with exactly one
    /// [`DbEvent::RepeatChecked`] of the same `id` (a statement whose text is off the
    /// allowlist answers [`DbError::NotRepeatable`] without asking). It reads the catalog only;
    /// inside the user's block or a portal's transaction it runs under a savepoint of the
    /// driver's own (never one of the user's names) rolled back to after it, so it changes
    /// nothing there; inside an aborted block it is not asked and answers a refusal. A cancel
    /// stops it.
    CheckRepeat {
        id: u64,
        sql: String,
    },
    /// Fetch past a result whose portal was closed: run `sql` again as run
    /// `id` (one statement, the app's allowlist of `sql::risk::repeat`, whose server side is
    /// asked first: a statement it refuses fails with [`DbError::NotRepeatable`] and is not
    /// sent), read and drop its first `skip` rows, and answer like `Execute`: the next page with
    /// its columns and `more` (an empty last page when the result now has no more than `skip`
    /// rows), `Done` or `Failed`; later pages come with `FetchMore`. Inside the user's block it
    /// runs under a savepoint, released when its portal ends and rolled back to when it fails
    /// or is cancelled. `paging` as for `Execute`; `max_rows` as for `Execute`, counted past
    /// the `skip` rows (the rows the result may still show after them).
    Resume {
        id: u64,
        sql: String,
        skip: u64,
        paging: PagingMode,
        max_rows: Option<u64>,
    },
    /// Read every row of `sql` (one statement that reads) for an export to a file, into `sink`
    /// a batch of at most `batch` rows (and about [`EXPORT_BATCH_BYTES`]) at a time (its columns first, [`ExportBatch`]), awaiting
    /// room in the channel before reading on: the export's memory stays bounded whatever the
    /// result's size, and the rows never go through the UI's events. Answered with exactly one
    /// [`DbEvent::Exported`] of the same `id`, after the last batch was sent and `sink` was
    /// dropped.
    ///
    /// `guard` says why it may run ([`ExportGuard`]). Outside the user's block it reads in a
    /// read-only transaction of its own (MySQL: without the session's paging limit): it never
    /// writes. Inside the user's block it reads there (seeing
    /// what the block changed), PostgreSQL under a savepoint of the driver's own released after
    /// it and rolled back to when it fails or is cancelled, so the block is never aborted; an
    /// aborted block refuses it ([`DbError::NotSupported`]) without running anything. A cancel
    /// stops it. When `sink` is closed (the file could not be written), the statement is
    /// stopped and the answer says it did not read to the end ([`ExportRead::complete`]).
    Export {
        id: u64,
        sql: String,
        guard: ExportGuard,
        sink: ExportSink,
        batch: usize,
    },
    /// Apply a result's changes: run `steps` (an `edit::Plan`'s, written and checked by `edit`)
    /// in order, in one transaction, each one's count compared with what it must give
    /// ([`Expect`](crate::edit::Expect)), stopping at the first that fails or gives another
    /// count. Answered with exactly one [`DbEvent::Applied`] of the same `id`.
    ///
    /// Inside a transaction block (the user's, or one opened for manual commit) it runs under a
    /// savepoint of the driver's: released when every step stood, rolled back to otherwise, so
    /// the block keeps what it held before and nothing is committed; an aborted block refuses it
    /// ([`DbError::NotSupported`]) without running anything. Outside a block it opens a
    /// transaction ([`ApplyTx`]): committed after the last step, or left open for the user to
    /// commit (reported as one opened for manual commit, [`DbEvent::ManualBegun`] with index 0);
    /// rolled back when a step fails. A read-only session refuses it
    /// ([`DbError::ReadWriteRefused`]) without sending anything. A result held open ends first,
    /// as for any other command. A cancel stops it between or during steps, and nothing stays.
    ///
    /// Drivers without [`Capabilities::edit`](super::Capabilities) answer
    /// [`DbError::NotSupported`].
    ApplyEdits {
        id: u64,
        steps: Vec<crate::edit::Step>,
        tx: ApplyTx,
    },
    /// What the check of a file against `table` needs ([`ImportFacts`]), read by a query session
    /// that has no transaction open and leaves none. It waits as long for a lock as the import does
    /// ([`IMPORT_LOCK_WAIT`](super::IMPORT_LOCK_WAIT)), and so may the session after it. Answered with
    /// exactly one [`DbEvent::ImportPrepared`] of the same `id`.
    PrepareImport {
        id: u64,
        table: crate::edit::TableRef,
    },
    /// Say of the rows of a file that is checked which have their key in the table of `plan` already: each question of
    /// `questions` is answered on its way ([`KeyQuestion::answered`](super::KeyQuestion::answered)), in a read
    /// transaction of its own that ends with it, so that none is open while the file is read. An import asks again.
    /// Answered with exactly one [`DbEvent::KeysAsked`] of the same `id`, once the asker is gone or at the first
    /// question that fails.
    ///
    /// Like [`DbCommand::Import`] it wants a session of its own, which is set as an import's is, refuses one that is
    /// read-only or has a transaction open, and ends after the answer.
    AskKeys {
        id: u64,
        plan: Box<ImportPlan>,
        questions: KeyQuestions,
    },
    /// Put the rows of `rows` into the table of `plan`, all in one transaction, which is committed
    /// only after [`ImportBatch::End`](super::ImportBatch::End) and only when the server counted
    /// every row, stored what it alone can judge as it was sent, and the table is still the one
    /// the rows were checked against. Anything else rolls it back: a statement that fails is the
    /// last one sent. Answered with exactly one [`DbEvent::Imported`] of the same `id`.
    ///
    /// It wants a query session of its own, opened for it: the session is changed for the import
    /// (its lock waits, its SQL mode, `IDENTITY_INSERT`) and ends after the answer without
    /// [`DbEvent::Lost`], so that no other statement runs with those changes (one cancelled before
    /// it started changed nothing: that session stays). A session with a
    /// transaction open refuses it, and so does a read-only one ([`DbError::ReadWriteRefused`]).
    /// A cancel stops it up to the commit; a commit that was sent is waited for.
    Import {
        id: u64,
        plan: Box<ImportPlan>,
        rows: ImportRows,
    },
    /// One tick of a monitor session ([`super::SessionRole::Monitor`]): read what `want` asks
    /// for in one read-only transaction (PostgreSQL) or one statement after another (MySQL),
    /// each statement under `want.limit`. Answered with [`DbEvent::MonitorSnapshot`] of the
    /// same `request`; other sessions answer it with [`DbError::NotSupported`].
    MonitorTick {
        request: u64,
        want: crate::monitor::Want,
    },
    /// The whole text of the statement `ask` names, read by a monitor session in one read of
    /// its own (the list holds only its start): given only while that session still runs that
    /// statement. Answered with [`DbEvent::MonitorQueryText`] of the same `request`; other
    /// sessions answer it with [`DbError::NotSupported`].
    MonitorQueryText {
        request: u64,
        ask: crate::monitor::TextAsk,
    },
    /// What a monitor session's server says about its replication (whether it takes changes
    /// from another server, the servers that take changes from it, PostgreSQL's slots), read in
    /// one read of its own, each statement under `limit`. Answered with
    /// [`DbEvent::MonitorReplication`] of the same `request`; other sessions answer it with
    /// [`DbError::NotSupported`].
    MonitorReplication {
        request: u64,
        limit: std::time::Duration,
    },
    /// An action of a monitor session on another session of its server: `kind` on `target`,
    /// sent only if the target still is what the row the user acted on showed. Answered with
    /// [`DbEvent::MonitorActionDone`] of the same `request`; other sessions answer it with
    /// [`DbError::NotSupported`] and send nothing.
    MonitorAction {
        request: u64,
        kind: crate::monitor::ActionKind,
        target: crate::monitor::ActionTarget,
    },
    /// A monitor session's read of the one session `target` names, after an action on it.
    /// Answered with [`DbEvent::MonitorFollowUp`] of the same `request`; other sessions answer
    /// it with [`DbError::NotSupported`].
    MonitorFollowUp {
        request: u64,
        target: crate::monitor::ActionTarget,
    },
    /// Which server session is this connection's own, asked when the app needs it (the monitor
    /// marks the rows of its own tabs). Answered with [`DbEvent::ServerSession`] of the same
    /// `request`. Nothing is asked of the server at connect for it: a query session answers
    /// from what its connect already learnt, else checks once (one short read, never inside an
    /// open transaction block) and keeps the answer for the connection. Other sessions answer
    /// [`OwnSession::NotKnown`].
    ServerSession {
        request: u64,
    },
    /// The query that says whether this connection's own session is still on its server, for the
    /// time after the connection was lost: while it is there, what became of its statement is not
    /// decided. Asked of a query session between two runs, with nothing held open, when it did not say
    /// so as it connected ([`DbEvent::SessionQuery`] without a request): PostgreSQL's, whose connect
    /// asks nothing, makes one short read, never inside an open transaction block. Answered with
    /// [`DbEvent::SessionQuery`] of the same `request`. (A read here would change what the user's next statement sees of the one
    /// before, `ROW_COUNT()` or `@@ROWCOUNT`, on the other servers.)
    SessionQuery {
        request: u64,
    },
    /// A command of user text (`command`), with the engines whose rules the app judged it on and
    /// the dialect it read it in (`None`: not said). A MySQL-family session whose server's
    /// reports name more engines sends nothing of it and answers [`DbError::ReportsChanged`];
    /// one whose own dialect gives its text another verdict sends nothing either and answers
    /// [`DbError::JudgedOtherwise`]; any other session takes `command` as it is.
    Judged {
        judged: crate::sql::risk::mysql::Judged,
        dialect: Option<crate::sql::dialect::Dialect>,
        command: Box<DbCommand>,
    },
}

/// The answer to [`DbCommand::ServerSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnSession {
    /// The connection reaches the server directly (verified, not assumed): `id` (PostgreSQL
    /// backend pid, MySQL connection id) is this connection's session and no other client's.
    /// It holds for this connection only: a reconnect is a new session. `login` is a mark of its
    /// login where the server gives an id again at once (SQL Server, as
    /// [`crate::monitor::SessionRow::thread`]).
    Direct { id: i64, login: Option<u64> },
    /// The connection goes through a pooler: the server session it talks to is not its own.
    NotDirect,
    /// Not known now (the check failed, or a transaction block is open); asking again later may
    /// tell.
    NotKnown,
}

/// How [`DbCommand::ApplyEdits`] stands to a transaction when no block is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyTx {
    /// In a transaction of its own, committed after its last step.
    Commit,
    /// In a transaction opened for manual commit, left open after its last step, as
    /// [`TxStep::Open`] opens one (`idle_timeout` as for [`TxRule::Manual`]).
    Keep { idle_timeout: Option<Duration> },
}

/// What one step of [`DbCommand::ApplyEdits`] did.
#[derive(Clone, Debug, Default)]
pub struct AppliedStep {
    /// The rows it returned (a check) or changed (a write), as the server counted them.
    pub count: u64,
    /// The rows it returned with their columns (PostgreSQL's `RETURNING *`): the values the
    /// table holds after it, defaults and triggers included. `None` for a check and for a write
    /// that returns none.
    pub returned: Option<(Vec<ColumnMeta>, Vec<Vec<Cell>>)>,
    /// The columns of `returned` (by index) whose values are not in the form a result shows
    /// them (PostgreSQL's text output of a type a result reads otherwise, e.g. a timestamp):
    /// only a run of the query shows them as the result does.
    pub unshown: Vec<usize>,
    /// The value an `AUTO_INCREMENT` column took for an insert (MySQL), if any.
    pub insert_id: Option<u64>,
}

/// Why [`DbCommand::ApplyEdits`] did not apply its changes. Nothing of them was kept, unless
/// the error is [`DbError::CommitUnknown`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyFailure {
    /// The step that failed (from 0); `None` for the statements around them (the transaction's
    /// start or end).
    pub step: Option<usize>,
    pub why: ApplyError,
}

/// Why a step of [`DbCommand::ApplyEdits`] failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyError {
    /// It ran and gave another count than it must (`got` rows returned or changed).
    Count { got: u64 },
    /// A read of the table's columns ([`Expect::Columns`](crate::edit::Expect::Columns)) listed
    /// others than it must: `got`, as the server named them (none when it named none).
    Columns { got: Vec<String> },
    /// The session's time zone is `got` ([`Expect::Zone`](crate::edit::Expect::Zone)), another one than the rows were
    /// read in; empty when it was not said.
    Zone { got: String },
    /// A value read again ([`Expect::Same`](crate::edit::Expect::Same)) is written in another way than it was,
    /// and settings of the session decide how: `settings`, other now than when the session started, or not known
    /// to be those that the value was read in. Whether the value changed is not known.
    Settings { settings: Vec<String> },
    /// It failed, or was not sent (a cancel is [`DbError::Cancelled`]).
    Db(DbError),
}

/// The tables of a schema whose rows a read of another table of the schema reads too
/// ([`DbCommand::LoadChildren`]): each such table by name, with the tables of the schema it
/// is read with, nearest first (its parent, then the parent's parent, and so on; a table that
/// inherits from several has each of them). Tables of other schemas are left out.
pub type Children = BTreeMap<String, Vec<String>>;

/// Why an export's statement may run ([`DbCommand::Export`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportGuard {
    /// On the allowlist of `sql::risk::repeat`, whose server side is asked right before (inside
    /// the user's block, in the request that sets the driver's savepoint): a statement it refuses
    /// answers [`DbError::NotRepeatable`] and is not sent.
    Repeatable,
    /// The user was asked and said to run it again (it is not on the allowlist).
    Confirmed,
    /// A chunk of a table read by its key (`export::keyset`), written by the app: a short read
    /// that gives up behind a lock (PostgreSQL: `lock_timeout` in its transaction; MySQL: the
    /// statement's own hint).
    Keyset,
    /// As [`ExportGuard::Repeatable`], and the read gives up behind a lock as a keyset chunk does
    /// ([`DbError::LockTimeout`] after [`LOCK_WAIT_SECS`] at most; a shorter wait of the
    /// session's own stays): a whole table read in one statement, which must not queue behind
    /// another session's `ALTER TABLE`. Inside the user's block (PostgreSQL) the block's own wait
    /// applies, as for a keyset chunk.
    ///
    /// [`LOCK_WAIT_SECS`]: crate::export::keyset::LOCK_WAIT_SECS
    RepeatableBounded,
    /// As [`ExportGuard::Confirmed`] (the user agreed to its read, which the allowlist does not
    /// take: a view's, whose query runs on the server), bounded as
    /// [`ExportGuard::RepeatableBounded`] is.
    ConfirmedBounded,
}

impl ExportGuard {
    /// Whether the statement must be on the allowlist of `sql::risk::repeat`.
    pub fn repeatable(self) -> bool {
        matches!(self, ExportGuard::Repeatable | ExportGuard::RepeatableBounded)
    }

    /// Whether the read gives up behind a lock after
    /// [`LOCK_WAIT_SECS`](crate::export::keyset::LOCK_WAIT_SECS).
    pub fn bounded(self) -> bool {
        matches!(self, ExportGuard::Keyset | ExportGuard::RepeatableBounded | ExportGuard::ConfirmedBounded)
    }
}

/// What [`DbCommand::Export`] sends to its sink: the result's columns once, then its rows.
#[derive(Debug)]
pub enum ExportBatch {
    Columns(Vec<ColumnMeta>),
    Rows(Vec<Vec<Cell>>),
    /// The values of the next `Rows` whose storage class their shown form does not say, sent
    /// right before them by a driver whose columns hold values of any class (SQLite): rows
    /// without it say nothing of their values' classes.
    Classes(StorageClasses),
}

/// Where [`DbCommand::Export`] sends its rows: a bounded channel, so a reader slower than the
/// server holds the statement back instead of the rows piling up.
pub type ExportSink = tokio::sync::mpsc::Sender<ExportBatch>;

/// About the most bytes of values a batch of [`DbCommand::Export`] holds: wide rows (documents,
/// images) make smaller batches, so memory is bounded by bytes as well as by rows.
pub const EXPORT_BATCH_BYTES: usize = 8 << 20;

/// What an export's statement read ([`DbEvent::Exported`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportRead {
    /// Rows sent to the sink.
    pub rows: u64,
    /// The last row sent (a keyset's next chunk starts after it).
    pub last: Option<Vec<Cell>>,
    /// The result was read to its end; `false` when the sink closed first and the statement
    /// was stopped.
    pub complete: bool,
}

/// The rows a peek read ([`DbEvent::Peeked`]): the columns of its statement, at most its
/// `max_rows` rows, each value shown as a cell of a result is, and whether another row followed.
#[derive(Clone, Debug)]
pub struct PeekedRows {
    pub columns: Vec<ColumnMeta>,
    pub rows: Vec<Vec<Cell>>,
    /// More rows followed the ones read.
    pub more: bool,
    /// The storage classes the values' shown forms do not say, as [`DbEvent::Classes`] says them
    /// of a page (SQLite); `None` where every value is of its column's type.
    pub classes: Option<StorageClasses>,
}

/// The values of one column and the rows that hold each ([`DbEvent::GroupCounted`]), most rows
/// first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupCounts {
    /// At most [`GROUP_VALUES`] values.
    pub values: Vec<GroupValue>,
    /// The column has more values than these.
    pub more: bool,
}

/// One value of a column ([`GroupCounts`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupValue {
    /// The value as the session shows a cell of it; `None` for NULL, or for a value not sent
    /// (`whole` false).
    pub value: Cell,
    /// The value was sent: it is at most [`GROUP_PREVIEW`](crate::query::GROUP_PREVIEW) bytes
    /// long. A longer one comes as its length alone, and so does one whose text could not be
    /// told ([`GroupValue::inexact`]).
    pub whole: bool,
    /// Its length in bytes as the server measures it (as shown, for a type of short values);
    /// `None` for NULL.
    pub bytes: Option<u64>,
    /// The rows that hold it.
    pub rows: u64,
    /// Its group may hold other values that start with the same bytes: the server groups such
    /// values by their first bytes only (MySQL's `max_sort_length`), and this one is at least
    /// that long ([`GroupCounts::mark_prefix`]). Its rows may not all hold it, so a filter on it
    /// would not find them all: never one to pick, whether it was sent (`whole`) or not.
    pub prefix: bool,
    /// The value was sent, but as a value of an expression, which the server may write otherwise
    /// than the grid's cell of the column (MySQL writes a column by its attributes: `YEAR`
    /// `0000`, `ZEROFILL` padding), and it could not be told to be the cell's text: not shown
    /// (`value` `None`, `whole` false), never one to pick ([`GroupCounts::mark_inexact`]).
    pub inexact: bool,
}

/// What a row of a group count's answer takes as it comes from the server besides its value:
/// its length and its count (an `int4` and an `int8` binary, or at most 4 and 20 digits as
/// text), each with its own length, and the row's framing.
pub const GROUP_ROW_OVERHEAD: usize = 64;

/// What a group count's answer may take, checked row by row as it is read
/// ([`GroupBudget::take`]): at most [`GROUP_VALUES`] + 1 rows (the statement's `LIMIT`), each of
/// a value of at most the bytes the driver knows its form on the wire takes for a value whose
/// text the server sent only up to [`GROUP_PREVIEW`](crate::query::GROUP_PREVIEW) bytes
/// ([`GroupBudget::new`]), and
/// [`GROUP_ROW_OVERHEAD`]. An answer past it is not the one the statement was written for (a
/// column whose type changed since): [`DbError::SchemaChanged`], and the reading stops.
#[derive(Clone, Copy, Debug)]
pub struct GroupBudget {
    rows: usize,
    row_bytes: usize,
}

impl GroupBudget {
    /// The budget of an answer whose value takes at most `value_bytes` bytes on the wire.
    pub fn new(value_bytes: usize) -> Self {
        Self { rows: 0, row_bytes: value_bytes + GROUP_ROW_OVERHEAD }
    }

    /// One more row of `bytes` bytes as received; past the budget, why it is refused.
    pub fn take(&mut self, bytes: usize) -> Result<(), DbError> {
        self.rows += 1;
        if self.rows > GROUP_VALUES + 1 || bytes > self.row_bytes { Err(DbError::SchemaChanged) } else { Ok(()) }
    }
}

impl GroupCounts {
    /// The rows of a group count's statement (`query::group_count`: the value when sent, its
    /// length, its rows), decoded as the session decodes cells. One more row than
    /// [`GROUP_VALUES`] says there are more. A count that does not read as a number:
    /// [`DbError::NoResult`].
    pub fn from_rows(rows: Vec<Vec<Cell>>) -> Result<Self, DbError> {
        let mut values = Vec::with_capacity(rows.len().min(GROUP_VALUES));
        let more = rows.len() > GROUP_VALUES;
        for row in rows.into_iter().take(GROUP_VALUES) {
            let mut cells = row.into_iter();
            let (Some(value), Some(length), Some(Some(count))) = (cells.next(), cells.next(), cells.next()) else {
                return Err(DbError::NoResult);
            };
            let rows = count.trim().parse::<u64>().map_err(|_| DbError::NoResult)?;
            let length = match length {
                Some(l) => Some(l.trim().parse::<u64>().map_err(|_| DbError::NoResult)?),
                None => None,
            };
            let whole = value.is_some() || length.is_none();
            let bytes = length.or_else(|| value.as_ref().map(|v| v.len() as u64));
            values.push(GroupValue { value, whole, bytes, rows, prefix: false, inexact: false });
        }
        Ok(Self { values, more })
    }

    /// Take back the values whose text could not be told to be the grid's ([`GroupValue::inexact`]):
    /// `inexact` says so for each row of the statement, in order.
    pub fn mark_inexact(&mut self, inexact: &[bool]) {
        for (v, _) in self.values.iter_mut().zip(inexact).filter(|(_, i)| **i) {
            v.value = None;
            v.whole = false;
            v.inexact = true;
        }
    }

    /// Mark the values the server may have grouped by a prefix of `limit` bytes
    /// ([`GroupValue::prefix`]): those at least that long; every one but NULL when the limit is
    /// not known (`None`).
    pub fn mark_prefix(&mut self, limit: Option<u64>) {
        for v in &mut self.values {
            v.prefix = v.bytes.is_some_and(|b| limit.is_none_or(|l| b >= l));
        }
    }
}

impl DbCommand {
    /// Whether this command carries the user's text (a statement the app judged before
    /// sending it): the ones a [`DbCommand::Judged`] wraps.
    pub fn carries_user_text(&self) -> bool {
        matches!(
            self,
            DbCommand::Execute { .. }
                | DbCommand::Resume { .. }
                | DbCommand::Count { .. }
                | DbCommand::GroupCount { .. }
                | DbCommand::Peek { .. }
                | DbCommand::Estimate { .. }
                | DbCommand::CheckRepeat { .. }
                | DbCommand::Export { .. }
                | DbCommand::ApplyEdits { .. }
        )
    }

    /// The command, the engines it was judged on and the dialect it was read in: those a
    /// [`DbCommand::Judged`] names, else its own engine's (a command no judgement names claims
    /// no more).
    #[allow(clippy::type_complexity)]
    pub fn unwrap_judged(self) -> ((crate::sql::risk::mysql::Judged, Option<crate::sql::dialect::Dialect>), DbCommand) {
        match self {
            DbCommand::Judged { judged, dialect, command } => ((judged, dialect), *command),
            command => ((crate::sql::risk::mysql::Judged::Own, None), command),
        }
    }

    /// The answer of a session that does not do this command: [`DbError::NotSupported`] in the
    /// event its kind is answered with, so the caller's wait for it ends.
    pub fn not_supported(&self) -> DbEvent {
        let error = DbError::NotSupported;
        match self {
            DbCommand::LoadSchemas => DbEvent::Schemas(Err(error)),
            DbCommand::LoadObjects { schema } => DbEvent::Objects { schema: schema.clone(), result: Err(error) },
            DbCommand::LoadRoutines { schema } => DbEvent::Routines { schema: schema.clone(), result: Err(error) },
            DbCommand::LoadCatalog => DbEvent::Catalog(Err(error)),
            DbCommand::LoadKeys => DbEvent::Keys(Err(error)),
            DbCommand::LoadDatabases => DbEvent::Databases(Err(error)),
            DbCommand::LoadTypeKinds { oids } => DbEvent::TypeKinds { oids: oids.clone(), result: Err(error) },
            DbCommand::LoadExtensionFunctions { extensions } => {
                DbEvent::ExtensionFunctions { extensions: extensions.clone(), result: Err(error) }
            }
            DbCommand::LoadStructure { schema, table } => {
                DbEvent::Structure { schema: schema.clone(), table: table.clone(), result: Err(error) }
            }
            DbCommand::LoadDdl { id, .. } => DbEvent::Ddl { id: *id, result: Err(error) },
            DbCommand::LoadTableKeys { id, .. } => DbEvent::TableKeys { id: *id, result: Err(error) },
            DbCommand::LoadChildren { id, .. } => DbEvent::Children { id: *id, result: Err(error) },
            DbCommand::Execute { id, .. }
            | DbCommand::Resume { id, .. }
            | DbCommand::FetchMore { id }
            | DbCommand::ClosePortal { id }
            | DbCommand::EndTx { id, .. } => DbEvent::Failed { id: *id, error, cancelled: false },
            DbCommand::Count { id, .. } => DbEvent::Counted { id: *id, result: Err(error), snapshot: false },
            DbCommand::GroupCount { id, .. } => DbEvent::GroupCounted { id: *id, result: Err(error), snapshot: false },
            DbCommand::Peek { id, .. } => DbEvent::Peeked { id: *id, result: Err(error) },
            DbCommand::Estimate { id, .. } => DbEvent::Estimated { id: *id, result: Err(error) },
            DbCommand::CheckRepeat { id, .. } => DbEvent::RepeatChecked { id: *id, result: Err(error) },
            DbCommand::Export { id, .. } => DbEvent::Exported { id: *id, result: Err(error), cancelled: false },
            DbCommand::ApplyEdits { id, .. } => {
                DbEvent::Applied { id: *id, result: Err(ApplyFailure { step: None, why: ApplyError::Db(error) }) }
            }
            DbCommand::PrepareImport { id, .. } => DbEvent::ImportPrepared { id: *id, result: Err(error) },
            DbCommand::AskKeys { id, .. } => {
                DbEvent::KeysAsked { id: *id, result: Err(Box::new(ImportFailure::before(error.into()))) }
            }
            DbCommand::Import { id, .. } => {
                DbEvent::Imported { id: *id, result: Err(Box::new(ImportFailure::before(error.into()))) }
            }
            DbCommand::MonitorTick { request, .. } => {
                DbEvent::MonitorSnapshot { request: *request, result: Err(error) }
            }
            DbCommand::MonitorQueryText { request, .. } => {
                DbEvent::MonitorQueryText { request: *request, result: Err(error) }
            }
            DbCommand::MonitorReplication { request, .. } => {
                DbEvent::MonitorReplication { request: *request, result: Err(error) }
            }
            DbCommand::MonitorAction { request, .. } => {
                DbEvent::MonitorActionDone { request: *request, outcome: crate::monitor::ActionOutcome::Failed(error) }
            }
            DbCommand::MonitorFollowUp { request, .. } => {
                DbEvent::MonitorFollowUp { request: *request, result: Err(error) }
            }
            DbCommand::ServerSession { request } => {
                DbEvent::ServerSession { request: *request, own: OwnSession::NotKnown, shown: None }
            }
            DbCommand::SessionQuery { request } => DbEvent::SessionQuery { request: Some(*request), sql: None },
            DbCommand::Judged { command, .. } => command.not_supported(),
        }
    }

    pub fn is_meta(&self) -> bool {
        matches!(
            self,
            DbCommand::LoadSchemas
                | DbCommand::LoadObjects { .. }
                | DbCommand::LoadRoutines { .. }
                | DbCommand::LoadCatalog
                | DbCommand::LoadKeys
                | DbCommand::LoadDatabases
                | DbCommand::LoadTypeKinds { .. }
                | DbCommand::LoadExtensionFunctions { .. }
                | DbCommand::LoadStructure { .. }
                | DbCommand::LoadDdl { .. }
                | DbCommand::LoadTableKeys { .. }
                | DbCommand::LoadChildren { .. }
        )
    }
}

#[derive(Clone, Debug)]
pub struct ColumnMeta {
    /// The column's name in the result (an alias when the query gives one).
    pub name: String,
    /// The type as the server names it, shown as it is (PostgreSQL: `int4`, `text[]`).
    pub type_name: String,
    /// A number type: the same as [`ValueKind::is_number`] of `kind`.
    pub numeric: bool,
    /// A JSON type: the same as `kind` being [`ValueKind::Json`]; or a text column that holds
    /// JSON documents by its table's catalogue (MariaDB's JSON, a `LONGTEXT` with its check),
    /// marked in a table tab when its keys come and in any result by the profile's key
    /// catalogue: its values are shown, copied and exported as JSON, its kind stays.
    pub json: bool,
    /// What kind of value the column holds, whatever the server calls its type: the tools that
    /// treat values by kind (copy as SQL or JSON, the chart) read this, never `type_name`.
    pub kind: ValueKind,
    /// The table column this result column comes from, when the driver knows it (a plain
    /// column of a table; `None` for an expression, a function result, a literal).
    pub origin: Option<ColumnOrigin>,
    /// Its values are the server's text output, which may write dates, times or intervals in
    /// the session's settings ([`super::TextStyle`]): PostgreSQL's ranges and composites of
    /// them, and types the driver cannot tell. Such text reads back as the same values only
    /// where [`super::text_style::reads_same`] says so.
    pub styled: bool,
    /// Of a `styled` column: its text may hold a time with a time zone (a `timestamptz` or
    /// `timetz` in a range, an array or a composite, a type the driver cannot tell), which a
    /// `DateStyle` other than ISO writes with the zone's abbreviation (`CST`). Such text reads
    /// back in the reading session's `timezone_abbreviations`, which no server reports, so it
    /// reads the same only when written in ISO (numeric offsets).
    pub zoned: bool,
    /// What dates, times or intervals its values hold as the server reads them from text,
    /// whatever format the result read them in: text written to it is applied only in a form
    /// the server reads the same whatever the session's settings
    /// ([`super::text_style::reads_same_anywhere`]).
    pub dated: super::Dated,
    /// Of a text column: its values are read whole only while every character of them is ASCII.
    /// A SQL Server `char`, `varchar` or `text` column whose code page the driver decodes with a
    /// table not known to agree with the server's: a character outside ASCII may be shown as
    /// another one than the server holds, so such a value is not used where it must be the value
    /// itself (an SQL copy or export, a condition, an edit's row); it is still shown.
    pub ascii_whole_only: bool,
    /// Of a text column: a value of it the driver could not read as text is shown as
    /// [`not_decoded`] writes it (U+FFFD, then its bytes) or [`not_utf16`] does, which is not its
    /// text: such a value is not used where it must be the value itself (a copy or an export, a
    /// condition, an edit's row). A SQL Server `char`, `varchar` or `text` column, whose code page
    /// may have no table in the driver or a table that leaves bytes undefined, and an `nchar`,
    /// `nvarchar`, `ntext` or `xml` one, which holds any 16-bit units.
    pub undecodable: bool,
    /// Its values may have come cut: the session limited how much of each value of its type the
    /// server sends when the result was read (SQL Server's `TEXTSIZE`, for `varchar(max)`,
    /// `nvarchar(max)`, `varbinary(max)`, `text`, `ntext` and `image`), or may have. Such a value
    /// is still shown, but never used where it must be the value itself (a copy or an export,
    /// a condition, an edit's row).
    pub may_be_cut: bool,
    /// The digits of a second its type declares and each of its values has, where the result says
    /// them (SQL Server's `time`, `datetime2` and `datetimeoffset`: 0 to 7); `None` for any other
    /// type and on every other engine.
    pub second_digits: Option<u8>,
    /// How the grid tells the kind of each of its values ([`ColumnMeta::cell_kind`]): the
    /// driver says it by the type itself, never by the type's name. Only the look of a value
    /// follows it; the tools that treat values by kind read `kind`.
    pub cells: CellRule,
}

impl ColumnMeta {
    /// A result column whose `numeric`, `json` and `cells` follow from `kind`, so they cannot
    /// disagree with it (what a driver builds; a literal must keep them in step itself), not
    /// `styled`, holding no dates, its text read whole and decoded, its values not cut, the digits
    /// of a second not said.
    pub fn new(name: String, type_name: String, kind: ValueKind, origin: Option<ColumnOrigin>) -> Self {
        Self {
            name,
            type_name,
            numeric: kind.is_number(),
            json: kind == ValueKind::Json,
            kind,
            origin,
            styled: false,
            zoned: false,
            dated: super::Dated::No,
            ascii_whole_only: false,
            undecodable: false,
            may_be_cut: false,
            second_digits: None,
            cells: CellRule::Is(CellKind::of_kind(kind)),
        }
    }

    /// The kind value `v` of this column is shown as; `class` gives its storage class when the
    /// driver says one ([`StorageClasses`]), asked only of a column whose values are told by it.
    /// A column marked as JSON documents (`json`) is structured whatever its type.
    pub fn cell_kind(&self, v: &str, class: impl FnOnce() -> Option<StorageClass>) -> CellKind {
        if self.json { CellKind::Structured } else { self.cells.of(v, class) }
    }
}

/// The kind a value is shown as in the result grid: coarser than [`ValueKind`], and only for its
/// look. What is not certain is [`CellKind::Plain`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CellKind {
    /// Text, and any value the driver does not tell the kind of.
    #[default]
    Plain,
    Number,
    /// A date, a time, both, or a span of time.
    Date,
    Boolean,
    /// A value with a structure or no text of its own: JSON, XML, an array, binary data, a bit
    /// string, a UUID.
    Structured,
}

impl CellKind {
    /// The kind the values of a column of kind `kind` are shown as, as far as `kind` tells.
    pub fn of_kind(kind: ValueKind) -> Self {
        match kind {
            ValueKind::Integer | ValueKind::Decimal | ValueKind::Float => Self::Number,
            ValueKind::Date | ValueKind::Time | ValueKind::Timestamp | ValueKind::TimestampTz | ValueKind::Interval => {
                Self::Date
            }
            ValueKind::Bool => Self::Boolean,
            ValueKind::Json | ValueKind::Bytes | ValueKind::Bit | ValueKind::Array(_) => Self::Structured,
            ValueKind::Text | ValueKind::Other => Self::Plain,
        }
    }
}

/// How the kind of a column's values is told ([`ColumnMeta::cells`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CellRule {
    /// Every value is of this kind.
    Is(CellKind),
    /// A number type that stands for a boolean (MySQL's `BOOL`, a `TINYINT(1)`): `0` and `1` are
    /// booleans, any other value it holds is the number it is.
    ZeroOne,
    /// Each value is of its own storage class (SQLite): numbers and binary data by it, text as
    /// `text` says (what the column is declared to hold), and an integer `0` or `1` a boolean
    /// where the column is declared one (`flag`). A value whose class is not known is plain.
    ByClass { text: CellKind, flag: bool },
}

impl CellRule {
    /// The kind of value `v`; `class` gives its storage class, asked only where it matters.
    pub fn of(self, v: &str, class: impl FnOnce() -> Option<StorageClass>) -> CellKind {
        let zero_one = matches!(v, "0" | "1");
        match self {
            Self::Is(kind) => kind,
            Self::ZeroOne if zero_one => CellKind::Boolean,
            Self::ZeroOne => CellKind::Number,
            Self::ByClass { text, flag } => match class() {
                Some(StorageClass::Integer) if flag && zero_one => CellKind::Boolean,
                Some(StorageClass::Integer | StorageClass::Real) => CellKind::Number,
                Some(StorageClass::Blob | StorageClass::TextNotUtf8) => CellKind::Structured,
                Some(StorageClass::Text) => text,
                None => CellKind::Plain,
            },
        }
    }
}

/// What kind of value a result column holds, the same for every database. A driver maps its
/// own types to it; a type that fits none of these is [`ValueKind::Other`] (its values are
/// still shown and copied as the text the server gives).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ValueKind {
    /// Character data (`text`, `varchar`, `char`).
    Text,
    /// A whole number (`int2`/`int4`/`int8`, `oid`).
    Integer,
    /// An exact decimal number (`numeric`, `money`).
    Decimal,
    /// A floating-point number (`float4`, `float8`).
    Float,
    /// A boolean.
    Bool,
    /// JSON (`json`, `jsonb`).
    Json,
    /// Binary data (`bytea`).
    Bytes,
    /// A bit string (`bit`, `varbit`).
    Bit,
    /// A calendar date.
    Date,
    /// A time of day (within a day), with or without a time zone. A type that can be negative
    /// or longer than a day (MySQL's `TIME`) is not one: it is an [`ValueKind::Interval`].
    Time,
    /// A date and time without a time zone.
    Timestamp,
    /// A date and time with a time zone (a point in time).
    TimestampTz,
    /// A span of time (`interval`; MySQL's `TIME`, which can be negative or over 24 hours).
    Interval,
    /// An array of any number of dimensions; its elements are of the [`ArrayElement`] kind.
    Array(ArrayElement),
    /// Anything else (`uuid`, network addresses, ranges, geometry, enums, composites, a domain
    /// over a type other than a number, extension types, an array whose elements are none of
    /// the built-in types). The tools that read kinds treat such a column by its `type_name`, as
    /// they did before kinds: a type of the database's own may be named like a built-in one.
    Other,
}

/// The kind of an array's elements, as far as the tools read array values (the array's text,
/// `{1,2}`, split into its elements at commas; an array whose text is not split so is
/// [`ValueKind::Other`]). Kept apart from [`ValueKind`]: an array only needs to say
/// how its elements are written, and an array of arrays is just more dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArrayElement {
    /// Numbers (integers, decimals and floats).
    Number,
    /// Booleans (`t`/`f`).
    Bool,
    /// JSON values.
    Json,
    /// Any other element, read as text.
    Text,
}

impl ValueKind {
    /// A number: [`ValueKind::Integer`], [`ValueKind::Decimal`] or [`ValueKind::Float`].
    pub fn is_number(self) -> bool {
        matches!(self, Self::Integer | Self::Decimal | Self::Float)
    }
}

/// A column of a table, as the driver names it. [`KeyCatalog`](super::KeyCatalog) maps it to
/// the table's name and the column's keys.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ColumnOrigin {
    /// By number: the table's id and the column's number in it (PostgreSQL: the table's `oid`
    /// and the column's `attnum`, from the RowDescription of a result).
    Pg { table: u32, column: i16 },
    /// By name: a driver that names the column a result column comes from (MySQL's column
    /// definition: `schema`, `org_table`, `org_name`).
    Named { schema: String, table: String, column: String },
}

pub type Cell = Option<String>;

/// A value's storage class as the driver read it (SQLite's `sqlite3_column_type`), NULL aside,
/// and text that is not UTF-8 apart: that text is shown as its bytes, and no literal of SQL
/// text holds it. A column of a SQLite table that is not `STRICT` holds values of any class,
/// and a cell carries its text only: [`StorageClass::of_shown`] says the class each form is
/// shown in, and a value of another class than its form's is named by the page it came in
/// ([`StorageClasses`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StorageClass {
    Integer,
    Real,
    Text,
    Blob,
    /// Text whose bytes are not UTF-8, shown as its bytes (`0x…`).
    TextNotUtf8,
}

impl StorageClass {
    /// Every class, in a fixed order.
    pub const ALL: [StorageClass; 5] =
        [StorageClass::Integer, StorageClass::Real, StorageClass::Text, StorageClass::Blob, StorageClass::TextNotUtf8];

    /// The class a SQLite value shown as `v` is of by its form alone: `0x` and an even number of
    /// upper-case hexadecimal digits a blob, `Inf` and `-Inf` a real (its infinities), a number
    /// a real with a point or an exponent and an integer without, anything else text. Text that
    /// spells one of the other forms is of another class than its form's.
    pub fn of_shown(v: &str) -> StorageClass {
        if crate::export::mysql_hex(v) {
            StorageClass::Blob
        } else if v == "Inf" || v == "-Inf" {
            StorageClass::Real
        } else if crate::export::sql_number(v) {
            if v.contains(['.', 'e', 'E']) { StorageClass::Real } else { StorageClass::Integer }
        } else {
            StorageClass::Text
        }
    }
}

/// The values of a page of rows (or of an export's batch) whose storage class is not the one
/// their shown form says ([`StorageClass::of_shown`]): their row in the page, their column and
/// their class. Every other value of the page is of its form's class.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageClasses(pub Vec<(usize, usize, StorageClass)>);

/// How a value of a text column that the driver could not decode as text is shown (a SQL Server
/// `varchar` in a code page without a table, or with bytes its table does not define): U+FFFD,
/// then its bytes as `0x` and upper-case hexadecimal digits (`\u{FFFD}0xC9A1`). It is not the
/// value: a column that may hold one says so ([`ColumnMeta::undecodable`]).
pub fn not_decoded(bytes: &[u8]) -> String {
    format!("{NOT_DECODED}{}", bytes.iter().map(|b| format!("{b:02X}")).collect::<String>())
}

/// What [`not_decoded`] writes before the bytes.
const NOT_DECODED: &str = "\u{FFFD}0x";

/// How a value that is not valid UTF-16 is shown (a SQL Server `nvarchar` with half of a surrogate
/// pair, which the server stores as it comes): U+FFFD and `UTF-16:`, then its text with U+FFFD in
/// place of each unit that is none. As [`not_decoded`], it is not the value, and a column that may
/// hold one says so ([`ColumnMeta::undecodable`]). `bytes` is little-endian.
pub fn not_utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    format!("{NOT_UTF16}{}", String::from_utf16_lossy(&units))
}

/// Whether `text`, written from several values, has one in it that [`not_utf16`] shows: a statement
/// so written names or holds something else than the server does.
pub fn holds_not_utf16(text: &str) -> bool {
    text.contains(NOT_UTF16)
}

/// What [`not_utf16`] writes before the text.
const NOT_UTF16: &str = "\u{FFFD}UTF-16:";

/// What a value the driver could not read as text shows of it ([`undecoded`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undecoded<'v> {
    /// Its bytes, `0x` and the digits ([`not_decoded`]).
    Bytes(&'v str),
    /// Its text with U+FFFD in place of what is not valid UTF-16 ([`not_utf16`]).
    Utf16(&'v str),
}

/// What `v` shows when it is a value [`not_decoded`] or [`not_utf16`] wrote: by its form alone, so
/// it is asked of a column that may hold one ([`ColumnMeta::undecodable`]). U+FFFD elsewhere in a
/// text, or at its start, is a character as any other.
pub fn undecoded(v: &str) -> Option<Undecoded<'_>> {
    if let Some(text) = v.strip_prefix(NOT_UTF16) {
        return Some(Undecoded::Utf16(text));
    }
    let digits = v.strip_prefix(NOT_DECODED)?;
    let whole = digits.len() % 2 == 0 && digits.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'));
    whole.then(|| Undecoded::Bytes(&v['\u{FFFD}'.len_utf8()..]))
}

#[derive(Clone, Debug)]
pub enum Outcome {
    Affected(u64),
    Command(String),
}

/// What the server said of a statement beyond its outcome (MySQL's OK packet), for the run's
/// Messages. The default says nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatementInfo {
    /// The value an `AUTO_INCREMENT` column got from the statement (`LAST_INSERT_ID()`).
    pub insert_id: Option<u64>,
    /// How many warnings it raised (`SHOW WARNINGS` lists them, until the next statement).
    pub warnings: u16,
    /// The server's own words about it (`Rows matched: 1  Changed: 1  Warnings: 0`), shown as
    /// they are.
    pub message: Option<String>,
    /// Result sets after its first one (a procedure's) that were read and dropped: with rows
    /// (MySQL), or past the most SQL Server shows ([`DbEvent::SetRows`]).
    pub more_results: u32,
    /// MySQL: an `EXPLAIN ANALYZE` of a write ran on these tables, whose changes the rollback did
    /// not undo (`schema.table (engine)`), when the driver lets such a statement run.
    pub not_undone: Vec<String>,
}

/// What a MySQL query session's values were read in, as copying them as SQL needs it: the
/// session's time zone (a `TIMESTAMP` is shown in it) and the character set of its results'
/// text, as the server reports them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionValues {
    /// `@@time_zone` (`SYSTEM`, `+00:00`, `Europe/Berlin`).
    pub time_zone: String,
    /// `character_set_results`, or `character_set_connection` when that one is not UTF-8.
    pub charset: String,
}

impl SessionValues {
    /// What a driver reports as both values once it no longer knows them (code of the server's
    /// may have changed them without saying): no time zone or character set has this name.
    pub const UNKNOWN: &'static str = "unknown";

    /// The session's time zone is known (not [`SessionValues::UNKNOWN`]).
    pub fn zone_known(&self) -> bool {
        self.time_zone != Self::UNKNOWN
    }
}

/// The isolation level a session's transactions run in (MySQL's `transaction_isolation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Isolation {
    ReadUncommitted,
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

impl Isolation {
    /// The level a server names (`REPEATABLE-READ`, `READ COMMITTED`, any case); `None` for a
    /// name it is not.
    pub fn from_name(name: &str) -> Option<Self> {
        let words: Vec<String> =
            name.split(['-', ' ', '_']).filter(|w| !w.is_empty()).map(str::to_ascii_uppercase).collect();
        match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            ["READ", "UNCOMMITTED"] => Some(Isolation::ReadUncommitted),
            ["READ", "COMMITTED"] => Some(Isolation::ReadCommitted),
            ["REPEATABLE", "READ"] => Some(Isolation::RepeatableRead),
            ["SERIALIZABLE"] => Some(Isolation::Serializable),
            _ => None,
        }
    }
}

/// What a result's values were read in: the session's values when its first page came, kept
/// for its later pages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ReadIn {
    /// Not known (the session had not said, its driver does not, or the statement ran code of
    /// the server's that may change them while its result is read).
    #[default]
    Unknown,
    Values(SessionValues),
    /// The session's values changed between two pages of the result: its rows are not all read
    /// in the same.
    Changed,
}

impl ReadIn {
    /// What the first page of a result was read in: the session's `values` then.
    pub fn first(values: Option<&SessionValues>) -> Self {
        values.map_or(ReadIn::Unknown, |v| ReadIn::Values(v.clone()))
    }

    /// Another page of the result was read in `values`.
    pub fn page(&mut self, values: Option<&SessionValues>) {
        if let ReadIn::Values(v) = self
            && values != Some(&*v)
        {
            *self = ReadIn::Changed;
        }
    }
}

#[derive(Debug)]
pub enum DbEvent {
    /// What the server is, as the session's connection found it ([`ServerFacts`]): the first
    /// event of a session that connects, said once, after every step of opening it that can
    /// fail and before `Encryption` (a session that fails to open says only `ConnectFailed`).
    Server(Arc<ServerFacts>),
    /// How the connection's traffic goes (encrypted with TLS or not): sent right before
    /// `Connected`.
    Encryption(Encryption),
    Connected,
    /// The next result of run `id` (its first `Page` or `StepRows`) is read while code of the
    /// server's runs (a procedure, a prepared statement, an executable comment), which may change
    /// the session's values without saying, or by a statement that sets some for itself alone (MySQL's
    /// `SET_VAR` hint): what they were is not known ([`ReadIn::Unknown`]).
    ValuesNotKnown {
        id: u64,
    },
    /// What a query session's values are read in from now on ([`SessionValues`]): sent right
    /// after `Connected` by a driver whose results depend on it (MySQL), and again when it
    /// changes (a `SET time_zone`, `SET NAMES` the user ran).
    SessionValues(SessionValues),
    /// Whether the query session's settings that a session of its own would not share are those
    /// every session of the profile opens with (SQL Server: a `TEXTSIZE` that cuts nothing, so
    /// values show alike, and `IMPLICIT_TRANSACTIONS` off, so a read opens no transaction the
    /// session would say only once its result ended): sent right after `Connected` by a driver
    /// with such settings, and again when that changes. `false` also when it is not known.
    ValuesAsOpened(bool),
    /// How a PostgreSQL query session writes dates, times and intervals as text from now on
    /// ([`super::TextStyle`]; `None`: not known), as the server reported it: sent right before
    /// `Encryption` and `Connected`, and again when it changes. A page read while it changed (rows that may be
    /// written in two) comes between a `None` and the settings after it.
    TextStyle(Option<super::TextStyle>),
    /// The language the query session's text is read in from now on, where it is the
    /// session's own and not the engine's ([`Expected::language`](crate::engine::Expected)):
    /// MySQL's sql mode (`ANSI_QUOTES`, `NO_BACKSLASH_ESCAPES`) and whether its server reads
    /// dollar quotes. Sent right after `Connected`, and again when it changes (a `SET sql_mode`
    /// the user ran), as the server confirmed it.
    Language(crate::sql::dialect::Language),
    /// Sent right after `Connected` of a read-only session (a read-only policy) when the
    /// server did not apply the read-only default (a pooler that drops startup options): the
    /// session runs anyway, because the driver makes each transaction it opens read-only.
    ReadOnlyPerTransaction,
    /// Sent right before `Connected` of a metadata or monitor session whose server did not keep
    /// the session read-only (a reader that drops the setting): the session runs anyway, as it
    /// sends only the app's own fixed reads. What the server reported and answered, for the
    /// error log and the session view. A query session is refused instead.
    ReadOnlyUnconfirmed(String),
    /// Sent right after `Connected` of a query session opened in a schema of its own (before
    /// its `Context`) when the server did not apply the search path given as a startup option
    /// (a pooler that drops startup options): the driver sets it in each transaction the
    /// session runs instead (never for the session, which could outlive the transaction on a
    /// pooled connection).
    ContextPerTransaction,
    /// Sent after `Connected` of a PostgreSQL session, and after the `ReadOnlyPerTransaction`,
    /// `ContextPerTransaction` and `Context` that follow it, when a connection pooler refused the
    /// startup options the session was given (the read-only default, a schema's search path: a
    /// pooler that neither tracks nor ignores them, as PgBouncer by default): the session
    /// connected once more without them (a DSN's own options kept), and is read-only and in its
    /// schema per transaction instead, as behind a pooler that drops them. A statement that
    /// cannot run in a transaction then fails in a schema of its own
    /// ([`DbError::NeedsNoTransaction`]).
    StartupOptionsRefused,
    /// Sent right before `Encryption` and `Connected` of a PostgreSQL query session with
    /// start-up statements ([`super::ConnectOptions::session_sql`]) whose connection is not
    /// known to be direct (a pooler): they go first in each transaction as `SET LOCAL` instead
    /// of once for the session; `refused` are the indexes (from 0) of those that have no such
    /// form and were not sent at all.
    SessionPerTransaction {
        refused: Vec<usize>,
    },
    /// The query session stopped keeping prepared statements between transactions:
    /// the server lost them more than once (`26000`, invalid_sql_statement_name) or
    /// had one of the same name already (`42P05`), as behind a pooler in transaction mode that
    /// does not support them. Sent once per session, before the answer of the run that found
    /// out, which went through without them. Never sent when the profile turned the cache off.
    StatementCacheOff,
    /// `auth`: the server rejected or asked for a password (the UI may prompt for one).
    ConnectFailed {
        error: DbError,
        auth: bool,
    },
    Schemas(Result<Vec<String>, DbError>),
    Objects {
        schema: String,
        result: Result<SchemaObjects, DbError>,
    },
    /// The answer to [`DbCommand::LoadRoutines`] of `schema`, or why they could not be read.
    Routines {
        schema: String,
        result: Result<SchemaRoutines, DbError>,
    },
    /// The completion catalog (schemas, relations, columns), or why it could not be read.
    Catalog(Result<Catalog, DbError>),
    /// The key constraints of the tables (`DbCommand::LoadKeys`), or why they could not be
    /// read. Sent once after `Catalog` when the session connects, and again on request.
    Keys(Result<KeyCatalog, DbError>),
    /// The answer to `DbCommand::LoadDatabases`: the databases the user may connect to, by name.
    Databases(Result<Vec<String>, DbError>),
    /// The answer to [`DbCommand::LoadTypeKinds`] of `oids`: each type found with its kind
    /// (`typtype`: `b` base, `e` enum, `m` multirange, …); a type not among them no longer
    /// exists.
    TypeKinds {
        oids: Vec<u32>,
        result: Result<Vec<(u32, char)>, DbError>,
    },
    /// The answer to [`DbCommand::LoadExtensionFunctions`] of `extensions`: the database the
    /// session read them in (`current_database()`, as the server said) with those installed,
    /// their functions and the other functions of the same names, or why they could not be read.
    ExtensionFunctions {
        extensions: Vec<String>,
        result: Result<(String, crate::sql::risk::ExtensionFunctions), DbError>,
    },
    /// The answer to `DbCommand::LoadStructure`: the structure of `schema.table`, or why it
    /// could not be read (a table that no longer exists is the server's error).
    Structure {
        schema: String,
        table: String,
        result: Result<Box<TableStructure>, DbError>,
    },
    /// The answer to `DbCommand::LoadTableKeys` `id`: the table's keys, or why they could not be
    /// read (then they are not known: never taken for none).
    TableKeys {
        id: u64,
        result: Result<OrderKeys, DbError>,
    },
    /// The answer to `DbCommand::LoadDdl` `id`: the object's DDL as the catalog has it, or why
    /// it could not be read.
    Ddl {
        id: u64,
        result: Result<DdlSource, DbError>,
    },
    /// The answer to `DbCommand::LoadChildren` `id`: the tables of the schema read with another
    /// of its tables, or why they could not be read (then they are not known: never taken for
    /// none).
    Children {
        id: u64,
        result: Result<Children, DbError>,
    },
    /// Where the session works, as the server says right after `Connected` of a session opened
    /// in a context of its own (`Capabilities::contexts`; none for the profile's
    /// defaults): its database and the schemas of its search path that exist
    /// (a chosen schema missing here does not exist or cannot be used).
    Context {
        database: String,
        schemas: Vec<String>,
    },
    /// Sent right before the first `Page` of result `id` (a run's answer, or a `Resume`'s) when
    /// that page has more rows after it and the session did not keep them ([`PagingMode::NoHold`],
    /// outside the user's block): its server-side cursor and the transaction it needed have
    /// ended already. Nothing can be fetched from it (a `FetchMore` would get an empty last
    /// page); past the page the statement can only run again. Never sent for a result held open.
    Released {
        id: u64,
    },
    /// The values of the next `Page` or `StepRows` of run `id` whose storage class their shown
    /// form does not say, sent right before it by a driver whose columns hold values of any
    /// class (SQLite). A page without it says nothing of its values' classes.
    Classes {
        id: u64,
        classes: StorageClasses,
    },
    /// `columns` is `Some` for the first page of a result set.
    Page {
        id: u64,
        columns: Option<Vec<ColumnMeta>>,
        rows: Vec<Vec<Cell>>,
        more: bool,
        elapsed: Duration,
    },
    Done {
        id: u64,
        outcome: Outcome,
        elapsed: Duration,
    },
    Failed {
        id: u64,
        error: DbError,
        cancelled: bool,
    },
    /// What the server said of statement `index` (from 0) of run `id` beyond its outcome; sent
    /// before the statement's `Finished` or the run's answer (for a result read to its end
    /// later, once it ended; for a held result closed early, once its response ended).
    Info {
        id: u64,
        index: usize,
        info: StatementInfo,
    },
    /// A run of several statements (`Execute`) starts its statement `index` (from 0).
    Started {
        id: u64,
        index: usize,
    },
    /// Rows of statement `index`, a statement before the last of a run of several: it runs to
    /// its end (every row is fetched, as psql does, so volatile functions and row locks take
    /// effect for all of them) and its rows come page by page, `columns` with the first page,
    /// `more` until the last. Its `Finished` follows.
    StepRows {
        id: u64,
        index: usize,
        columns: Option<Vec<ColumnMeta>>,
        rows: Vec<Vec<Cell>>,
        more: bool,
    },
    /// Rows of result set `set` (from 1) of statement `index` of run `id`: a result set after
    /// the statement's first (a SQL Server batch's, a procedure's), a result of its own that is
    /// only read (never edited, nor run again alone). Its rows come page by page, `columns` with
    /// the first page, `more` until the last, every row of it read; the sets come in order,
    /// after the statement's first result set and before the statement's end: its `Finished`,
    /// or the run's answer (the first result set's last `Page`, sent after them). SQL Server, MySQL
    /// and MariaDB send them; the sets past a statement's first hundred are read and dropped
    /// ([`StatementInfo::more_results`]). `set` 0 is the last statement's first result set when
    /// its batch failed (or was stopped) before it was answered, sent so that every row the
    /// server sent stays: with `columns`, the whole set read so far (never shown before); without,
    /// the last rows of the answer shown and held (they end it: no more pages). The run's
    /// `Failed` follows.
    SetRows {
        id: u64,
        index: usize,
        set: u32,
        columns: Option<Vec<ColumnMeta>>,
        rows: Vec<Vec<Cell>>,
        more: bool,
    },
    /// A statement before the last of a run of several ended well: what it did (a statement
    /// with rows reports its command after its `StepRows`). The last one answers the run as
    /// usual.
    Finished {
        id: u64,
        index: usize,
        outcome: Outcome,
        elapsed: Duration,
    },
    /// Whether a transaction is open on the session's connection (an explicit `BEGIN` block,
    /// or the implicit one that holds a result's portal open).
    TxOpen(bool),
    /// SQLite: whether the session's open transaction holds the file's write lock, as the library
    /// says after each command: no other connection can write to the file until it ends.
    FileLocked(bool),
    /// SQLite: whether the session keeps a lock that lets it read the file (a transaction that only
    /// read, a result not read to its end): a commit of another connection waits for it, but in WAL.
    FileRead(bool),
    /// SQLite: a commit waited for a connection that reads the file and did not get through. It
    /// keeps a lock from it on, until the open transaction ends: no other connection can begin to
    /// read the file. Sent before the `Failed` of that commit.
    ReadersWait,
    /// How many levels the open transaction block has, when more than one may be (SQL Server's
    /// `@@TRANCOUNT`: a `BEGIN TRANSACTION` inside it adds one, and only the outermost `COMMIT`
    /// ends it): sent after the `Block(true)` that opened it when it opened with more than one,
    /// and whenever the number changed while it stays open. A block of a driver that never
    /// sends it has one level.
    TxLevels(u32),
    /// Whether the user's own transaction block (a `BEGIN` the user ran) is open: `TxOpen`
    /// also counts the transaction that holds a result's portal open, this does not
    /// (a result read inside the user's block is labelled so, and its portal is never
    /// closed for being idle). Sent when that changes, before the `TxOpen` of the same change.
    Block(bool),
    /// The answer to `DbCommand::Count` for result `id`: the number of rows, or why it could
    /// not be counted (a cancel is `DbError::Cancelled`). `snapshot`: it counted in a
    /// transaction with one snapshot for its whole life (the server said `REPEATABLE READ`, or on
    /// PostgreSQL `SERIALIZABLE`, in the count's own request; MySQL refuses a count inside a
    /// `SERIALIZABLE` transaction, [`DbError::LockingRead`]); otherwise it counted the rows committed when
    /// it ran, which may differ from the rows paged.
    Counted {
        id: u64,
        result: Result<u64, DbError>,
        snapshot: bool,
    },
    /// The answer to [`DbCommand::GroupCount`] `id`: the values and their rows, or why they could
    /// not be counted (a cancel is `DbError::Cancelled`). `snapshot` as for
    /// [`DbEvent::Counted`].
    GroupCounted {
        id: u64,
        result: Result<GroupCounts, DbError>,
        snapshot: bool,
    },
    /// The answer to [`DbCommand::Peek`] `id`: the rows it read, or why there are none (a cancel
    /// is `DbError::Cancelled`).
    Peeked {
        id: u64,
        result: Result<PeekedRows, DbError>,
    },
    /// The answer to [`DbCommand::Estimate`] `id`: the rows the planner expects, or why there is
    /// no estimate (a cancel is `DbError::Cancelled`).
    Estimated {
        id: u64,
        result: Result<u64, DbError>,
    },
    /// The answer to [`DbCommand::CheckRepeat`] `id`: `Ok` when the server has nothing against
    /// running the statement again.
    RepeatChecked {
        id: u64,
        result: Result<(), DbError>,
    },
    /// Whether the open transaction block is aborted: a statement in it failed, so the server
    /// refuses everything but `ROLLBACK` (or `ROLLBACK TO SAVEPOINT`) until it ends. Sent when
    /// that changes; `TxOpen(false)` ends it too.
    TxAborted(bool),
    /// SQLite: opening the session's file rolled back a transaction that another program had left
    /// unfinished in it as it ended. Sent right after `Connected`.
    UnfinishedRolledBack,
    /// SQLite: the path of the session's file leads elsewhere ([`DbError::FileAstray`], which a
    /// refused statement or commit comes with). Sent after the answer it belongs to.
    FileAstray {
        astray: crate::held::Astray,
        committed: bool,
    },
    /// Whether the session runs with autocommit, as the server says (MySQL's
    /// `SERVER_STATUS_AUTOCOMMIT`), when that changed: sessions start with it on; a statement
    /// of the user's (`SET autocommit = 0`) turns it off for the session, and every statement
    /// then opens a transaction (`Block`, `TxOpen`) that stays open until it is committed or
    /// rolled back.
    Autocommit(bool),
    /// The isolation level the query session's transactions run in, where the driver follows it
    /// (MySQL): sent right after `Connected`, and again when it changes (a `SET SESSION
    /// TRANSACTION ISOLATION LEVEL` the user ran). `None`: not known (the server did not report
    /// it, or the next transaction may run in another level the session does not report: a
    /// `SET TRANSACTION` without `SESSION`, or code of the server's that ran).
    Isolation(Option<Isolation>),
    /// The connection ended after `Connected` without the UI closing the session (network,
    /// server restart, `pg_terminate_backend`). Sent once, after the `Failed` of a statement
    /// that was running. Never sent before `Connected` (that is `ConnectFailed`) nor after
    /// `Session::close`.
    Lost {
        error: DbError,
    },
    /// Run (or count) `id` was cancelled, the server took the cancel, and the session is still
    /// waiting for it to end its statement (a large write rolls back for a long time, saying
    /// nothing meanwhile), the server having just said the statement is still there. Sent every
    /// few seconds while that lasts: the session is waiting on the server, not stuck, and the UI
    /// keeps it (only the driver decides to give a statement up).
    Stopping {
        id: u64,
    },
    /// The statement that runs was stopped (a cancel, or no more of its result is wanted), and what the
    /// server had sent before it stopped is still coming: how many bytes of it so far. Sent every second
    /// or so while more comes; then `None` once it is read, and the session goes on.
    Draining(Option<u64>),
    /// The server was asked to stop a statement that may have changed something, or to roll one back, and has
    /// sent nothing for this long: it may still be undoing changes, which takes as long as they took, and a
    /// server that hangs looks the same. Sent every second or so while that lasts; then `None` once it
    /// answered, and the session goes on.
    MayUndo(Option<Duration>),
    /// Run (or count) `id` was cancelled and the server refused the cancel: the statement runs
    /// as another account (MySQL: inside a `SQL SECURITY DEFINER` routine), sends nothing, and
    /// runs on to its end; closing the session would not stop it (the server does not look at
    /// its connection meanwhile), so the session keeps waiting for its answer. Sent every few
    /// seconds while that lasts: the session is waiting on the server, not stuck.
    CancelRefused {
        id: u64,
    },
    /// A cancel the user asked was sent, but the server did not confirm it (it did not close the
    /// cancel's connection) within `waited`: it may still stop whatever runs next in this
    /// session, an open transaction included, which then fails as the server says. Nothing else
    /// changes: the run it was for answered as it did, and the session goes on.
    CancelUnconfirmed {
        waited: Duration,
    },
    /// The answer to [`DbCommand::Export`] `id`: what it read, or why it stopped (a cancel is
    /// `cancelled`, with the error the server gave).
    Exported {
        id: u64,
        result: Result<ExportRead, DbError>,
        cancelled: bool,
    },
    /// Statement `index` of run `id` ran in a transaction block the driver opened right before
    /// it ([`TxRule::Manual`]), and succeeded: the block stays open for the user to commit or
    /// roll back. Sent right before the [`DbEvent::Block`] (`true`) of that block, so a block
    /// without it before is one the user opened.
    ManualBegun {
        id: u64,
        index: usize,
    },
    /// Run `id` failed or was cancelled in a transaction block the driver opened for it
    /// ([`TxRule::Manual`], at statement `index`): the driver rolled the new transaction back at
    /// once, so nothing the run did in it is kept and no block is left open. Sent after the
    /// run's answer; the `Block`/`TxOpen` changes follow when the block had been reported open.
    ManualRolledBack {
        id: u64,
        index: usize,
    },
    /// The run `id` failed in the transaction opened for manual commit and was **not** undone, as
    /// it has transaction control of its own: what it did before it failed is still in the
    /// transaction.
    RunKept {
        id: u64,
    },
    /// Run `id` failed or was cancelled in a transaction the driver opened for manual commit
    /// before the run ([`TxRule::Manual`]): everything the run did was rolled back to the
    /// driver's savepoint taken at its start, and the transaction stays open (not aborted) with
    /// what earlier runs did in it. Sent after the run's answer.
    RunRolledBack {
        id: u64,
    },
    /// The transaction open on the session (said with `Block(true)`) was ended by the server, not
    /// by the user's `COMMIT`/`ROLLBACK` nor [`DbCommand::EndTx`], during request `id` (a run's
    /// statement, an `EndTx` the server refused): `how` says whether its work was kept. Sent
    /// before the `Block(false)` of that change (a statement that opens another transaction at
    /// once: before the `Block(false)`, `Block(true)` pair).
    TxClosedBy {
        id: u64,
        how: ServerEnd,
    },
    /// The transaction open after a statement of run `id` began inside that statement (dynamic SQL, a
    /// procedure), which may have changed something before it began: what of the statement is in the
    /// transaction is not known. `ended`: how the statement ended the one that was open before it
    /// (`None`: none was, or it was not said open). Sent before the `Block(true)` of the new one, and
    /// before the `Block(false)` of the one that ended.
    TxBeganInside {
        id: u64,
        ended: Option<ServerEnd>,
    },
    /// The answer to [`DbCommand::EndTx`] `id`: how the transaction ended. The `Block` and
    /// `TxOpen` changes follow.
    TxEnded {
        id: u64,
        outcome: TxOutcome,
    },
    /// The answer to [`DbCommand::ApplyEdits`] `id`: what each step did, or why the changes were
    /// not applied. The transaction state changes it made follow.
    Applied {
        id: u64,
        result: Result<Vec<AppliedStep>, ApplyFailure>,
    },
    /// The answer to [`DbCommand::PrepareImport`] `id`.
    ImportPrepared {
        id: u64,
        result: Result<Box<ImportFacts>, DbError>,
    },
    /// The answer to [`DbCommand::AskKeys`] `id`: every question had its answer, or why the last one had none.
    KeysAsked {
        id: u64,
        result: Result<(), Box<ImportFailure>>,
    },
    /// [`DbCommand::Import`] `id` failed and is rolled back: no row of it is in the table. The session
    /// looks for the row the server refused ([`RowSearch`](super::RowSearch)) before it answers.
    ImportSearching {
        id: u64,
    },
    /// The statements of [`DbCommand::Import`] `id` all went well, and the commit goes to the server
    /// now: it cannot be stopped any more ([`ImportGate`](super::ImportGate)). `mark`: what names its
    /// transaction to the server later, when no answer comes ([`EditSql::decided`](crate::edit::EditSql::decided)).
    ImportCommitting {
        id: u64,
        mark: Option<String>,
    },
    /// The answer to [`DbCommand::Import`] `id`: how many rows went into the table, without those that were left out,
    /// or why none did ([`ImportFailure::left`] says where that is not certain).
    Imported {
        id: u64,
        result: Result<u64, Box<ImportFailure>>,
    },
    /// What the monitor session's server offers the monitor, learnt from its probe right after
    /// `Connected` (version, the account's privileges, the provider): the format its ticks read
    /// with, or why there is none (a server too old, a probe that failed). Sent once.
    Monitor(Result<crate::monitor::MonitorFormat, DbError>),
    /// The answer to [`DbCommand::MonitorTick`] `request`.
    MonitorSnapshot {
        request: u64,
        result: Result<crate::monitor::Snapshot, DbError>,
    },
    /// The answer to [`DbCommand::MonitorQueryText`] `request`.
    MonitorQueryText {
        request: u64,
        result: Result<crate::monitor::FullText, DbError>,
    },
    /// The answer to [`DbCommand::MonitorReplication`] `request`.
    MonitorReplication {
        request: u64,
        result: Result<crate::monitor::Replication, DbError>,
    },
    /// The answer to [`DbCommand::MonitorAction`] `request`: what was sent and what the server
    /// said.
    MonitorActionDone {
        request: u64,
        outcome: crate::monitor::ActionOutcome,
    },
    /// The answer to [`DbCommand::MonitorFollowUp`] `request`.
    MonitorFollowUp {
        request: u64,
        result: Result<crate::monitor::FollowUp, DbError>,
    },
    /// The answer to [`DbCommand::SessionQuery`] `request`, or (`None`) what a query session learnt as
    /// it connected, sent right after `Connected`: a query of one number, 1 while the
    /// session is there and 0 once it has ended, for the same user on another connection. It
    /// names the session so that a later one under a number used again is not taken for it.
    /// `None`: the session cannot be named so, or the user could not see it (behind a pooler,
    /// without the server's permission), or a transaction is open.
    SessionQuery {
        request: Option<u64>,
        sql: Option<String>,
    },
    /// The answer to [`DbCommand::ServerSession`] `request`.
    ServerSession {
        request: u64,
        own: OwnSession,
        /// For display only, with `own` not known: the id the server names this connection by,
        /// when that is the id the connection was greeted with (a MySQL-family session whose
        /// marker the server did not list). The monitor marks the tab's row by it; nothing else
        /// reads it, and it never says the connection reaches the server directly.
        shown: Option<i64>,
    },
}

#[cfg(test)]
mod tests;
