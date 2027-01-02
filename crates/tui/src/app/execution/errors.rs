//! Error texts for driver, TLS and dial failures.

use crate::app::persist;
use crate::app::*;
use datarig_core::driver::{CancelFailure, DbError};
use datarig_core::fault::FaultKind;
use datarig_core::profile::barrier::{Reason, kept};
use datarig_core::profile::file::Refused;
use datarig_core::profile::{HIDDEN_DSN, UNSHOWN};
use datarig_core::tls::{FileProblem, TlsFile, TlsProblem};
use datarig_core::transport::{DialError, Refusal};

impl App {
    /// The text of the failure an event carries (empty for other events): see
    /// [`App::db_error_text`].
    pub(in crate::app) fn event_error_text(&self, ev: &DbEvent) -> String {
        match ev {
            DbEvent::ConnectFailed { error, .. } | DbEvent::Lost { error } => self.connect_error_text(error),
            DbEvent::Failed { error, .. } => self.db_error_text(error),
            // The version the key metadata needs is the structure's too, in its own words.
            DbEvent::Structure { result: Err(DbError::ServerTooOld), .. } => {
                self.i18n.label(Label::TreeStructureTooOld).to_string()
            }
            DbEvent::Routines { result: Err(DbError::ServerTooOld), .. } => {
                self.i18n.label(Label::TreeRoutinesTooOld).to_string()
            }
            DbEvent::Structure { result: Err(DbError::Locked), .. } => {
                self.i18n.label(Label::TreeStructureLocked).to_string()
            }
            DbEvent::Schemas(Err(error))
            | DbEvent::Objects { result: Err(error), .. }
            | DbEvent::Routines { result: Err(error), .. }
            | DbEvent::Structure { result: Err(error), .. }
            | DbEvent::Catalog(Err(error))
            | DbEvent::Keys(Err(error)) => self.db_error_text(error),
            _ => String::new(),
        }
    }

    /// Why an `EXPLAIN ANALYZE` was not sent, naming its tables (`schema.table (engine)`) in the
    /// UI's language; with tables whose triggers the account cannot see, what to do about it.
    fn not_undoable_text(&self, tables: &[String]) -> String {
        const TRIGGER: &str = " (trigger)";
        const HIDDEN: &str = " (triggers not visible)";
        let hidden = tables.iter().any(|t| t.ends_with(HIDDEN));
        let named: Vec<String> = tables
            .iter()
            .map(|t| {
                if let Some(name) = t.strip_suffix(HIDDEN) {
                    format!("{name} ({})", self.i18n.label(Label::DbNotUndoableTriggersHidden))
                } else if let Some(name) = t.strip_suffix(TRIGGER) {
                    format!("{name} ({})", self.i18n.label(Label::DbNotUndoableTrigger))
                } else {
                    t.clone()
                }
            })
            .collect();
        let tables = named.join(", ");
        let m = if hidden { Msg::DbNotUndoableNoTrigger { tables } } else { Msg::DbNotUndoable { tables } };
        self.i18n.msg(&m).to_string()
    }

    /// Why SQL Server's plan action sent nothing, naming the objects a rollback may not undo
    /// with why, in the UI's language.
    fn plan_refused_text(&self, r: &datarig_core::sql::plan::mssql::Refusal) -> String {
        use datarig_core::sql::plan::mssql::{Refusal, Undone};
        let objects = match r {
            Refusal::Planned => return self.i18n.label(Label::DbPlanRefusedPlanned).to_string(),
            Refusal::Measured => return self.i18n.label(Label::DbPlanRefusedMeasured).to_string(),
            Refusal::NotUndone(objects) => objects,
        };
        let why = |u: &Undone| match u {
            Undone::Trigger => Label::DbNotUndoableTrigger,
            Undone::View => Label::DbPlanRefusedView,
            Undone::Synonym => Label::DbPlanRefusedSynonym,
            Undone::OtherDatabase => Label::DbPlanRefusedOtherDatabase,
            Undone::Hidden => Label::DbPlanRefusedHidden,
        };
        let named: Vec<String> =
            objects.iter().map(|(name, u)| format!("{name} ({})", self.i18n.label(why(u)))).collect();
        self.i18n.msg(&Msg::DbPlanRefusedNotUndone { objects: named.join(", ") }).to_string()
    }

    /// Text `text` of failure `e` of a connection, or that its reason is left out when it has a piece of
    /// the connection string or its password in it ([`Barrier`]). The app's own words around what a server
    /// or a library said do not count: a password can be one of them.
    fn held_back(&self, e: &DbError, text: String) -> String {
        let holds = |t: &String| self.barrier.holds(t);
        let held = match e {
            DbError::AccessDenied(t)
            | DbError::AuthUnsupported(t)
            | DbError::MonitorUnsupported(t)
            | DbError::ReadOnlyUnchecked(t)
            | DbError::EngineUnconfirmed { greeting: t }
            | DbError::ServerKeyFile { path: t, .. }
            | DbError::Tls(TlsProblem::NameMismatch { host: t } | TlsProblem::HostNotCheckable { host: t })
            | DbError::Transport(DialError::Refused { host: t, .. }) => holds(t),
            DbError::VersionUnsupported { server, needed } => holds(server) || holds(needed),
            // Any other: all of it, but for a fixed text.
            _ => holds(&text) && !Label::ALL.iter().any(|l| self.i18n.label(*l).to_string() == text),
        };
        if !held {
            return text;
        }
        // The server's code and the common reasons are told in words of our own.
        let (said, code) = match e {
            DbError::Server(m) => (m.text.as_str(), m.code.as_deref()),
            DbError::AccessDenied(m) => (m.as_str(), None),
            _ => ("", None),
        };
        let (reason, code) = kept(said, code);
        let reason = reason.map(|r| match r {
            Reason::LoginRefused => Label::DbReasonLogin,
            Reason::NoDatabase => Label::DbReasonNoDatabase,
            Reason::TooMany => Label::DbReasonTooMany,
            Reason::NotReady => Label::DbReasonNotReady,
            Reason::WantsTls => Label::DbTlsRequired,
        });
        let what = match (reason.map(|r| self.i18n.label(r).to_string()), code) {
            (Some(r), Some(c)) => format!("{r} ({c})"),
            (Some(one), None) | (None, Some(one)) => one,
            (None, None) => return self.i18n.label(Label::DbLeftOut).to_string(),
        };
        self.i18n.msg(&Msg::DbLeftOutBut { what }).to_string()
    }

    /// Why a connection did not open or was lost: also a server's message goes through the barrier, as it
    /// can repeat what it was sent.
    pub(in crate::app) fn connect_error_text(&self, e: &DbError) -> String {
        self.held_back(e, self.db_error_text(e))
    }

    /// A database failure as the UI says it: the server's own message as it is (it is data),
    /// anything else in words, with its raw detail in the error log. What is about the connection goes
    /// through the barrier; an answer to a statement does not, as it has the statement's words in it.
    pub(in crate::app) fn db_error_text(&self, e: &DbError) -> String {
        let text = self.db_error_words(e);
        match e {
            DbError::Settings(_)
            | DbError::Connection(_)
            | DbError::Transport(_)
            | DbError::Tls(_)
            | DbError::AccessDenied(_)
            | DbError::AuthUnsupported(_)
            | DbError::VersionUnsupported { .. }
            | DbError::EngineUnconfirmed { .. }
            | DbError::MonitorUnsupported(_)
            | DbError::ReadOnlyUnchecked(_)
            | DbError::ServerKeyFile { .. }
            | DbError::CancelNotTaken(_) => self.held_back(e, text),
            _ => text,
        }
    }

    fn db_error_words(&self, e: &DbError) -> String {
        let label = match e {
            DbError::Server(m) => return m.text.clone(),
            DbError::NeedsNoTransaction(s)
            | DbError::IdleInTransactionTimeout(s)
            | DbError::IdleSessionTimeout(s)
            | DbError::LockBusy(s) => {
                return s.clone();
            }
            DbError::LockTimeout(s) | DbError::ServerLockTimeout(s) => {
                return self.i18n.msg(&Msg::DbLockTimeoutAny { error: s.clone() }).to_string();
            }
            // Who asked to end the transaction says that the transaction is still open.
            DbError::TxStillOpen(error) => return self.db_error_text(error),
            DbError::Config(r) => return self.i18n.msg(&self.refused_reason(r)).to_string(),
            DbError::NoAnswer(d) => return self.i18n.msg(&Msg::DbNoAnswer { elapsed: *d }).to_string(),
            DbError::StopEndless(d) => return self.i18n.msg(&Msg::DbStopEndless { elapsed: *d }).to_string(),
            DbError::StopNoAnswer(d) => return self.i18n.msg(&Msg::DbStopNoAnswer { elapsed: *d }).to_string(),
            DbError::TimedOut(d) => {
                return self
                    .i18n
                    .msg(&Msg::DbStoppedAtLimit { limit: crate::app::estimate::fmt_limit(*d) })
                    .to_string();
            }
            DbError::RowsNotRead(n) => return self.i18n.msg(&Msg::DbRowsNotRead { count: *n }).to_string(),
            DbError::NotUndoable(t) if t.is_empty() => Label::DbNotUndoableUnread,
            DbError::NotUndoable(t) => return self.not_undoable_text(t),
            DbError::PlanRefused(r) => return self.plan_refused_text(r),
            DbError::StatementLogged(None) => Label::DbStatementLoggedUnread,
            DbError::StatementLogged(Some(format)) => {
                return self.i18n.msg(&Msg::DbStatementLogged { format: format.clone() }).to_string();
            }
            DbError::Closed => Label::DbClosed,
            DbError::NotSupported => Label::DbNotSupported,
            DbError::NotBuilt => Label::DbNotBuilt,
            DbError::UseRefused => Label::DbUseRefused,
            DbError::ReadOnlyAzure => Label::DbReadOnlyAzure,
            DbError::ReadOnlyUnchecked(error) => {
                return self.i18n.msg(&Msg::DbReadOnlyUnchecked { error: error.clone() }).to_string();
            }
            DbError::ReadOnlyWrites { fact, what, database } => {
                let fact = self.i18n.label(write_fact(*fact)).to_string();
                let what = what.clone();
                let msg = match database {
                    Some(database) => Msg::DbReadOnlyWritesIn { fact, what, database: database.clone() },
                    None => Msg::DbReadOnlyWrites { fact, what },
                };
                return self.i18n.msg(&msg).to_string();
            }
            DbError::ServerTooOld => Label::DbServerTooOld,
            DbError::SchemaChanged => Label::DbSchemaChanged,
            DbError::NoResult => Label::DbNoResult,
            DbError::Cancelled => Label::QueryCancelled,
            DbError::ReadWriteRefused => Label::DbReadWriteRefused,
            DbError::CopyStdio => Label::DbCopyStdio,
            DbError::CappedOutcome => Label::DbCappedOutcome,
            DbError::DollarQuotesUnknown => Label::EngineDollarQuotesUnknown,
            DbError::CommentUnsupported => Label::EngineCommentUnsupported,
            DbError::ReportsChanged => Label::EngineReportsChanged,
            DbError::JudgedOtherwise => Label::EngineJudgedOtherwise,
            DbError::ForeignCharsetText { reconnect: false } => Label::EngineForeignCharsetText,
            DbError::ForeignCharsetText { reconnect: true } => Label::EngineForeignCharsetTextReconnect,
            DbError::CharsetChangedInRun => Label::EngineCharsetChangedInRun,
            DbError::CopyStarted => Label::DbCopyStarted,
            DbError::ReadOnlyLost => Label::DbReadOnlyLost,
            DbError::NoTransaction => Label::DbNoTransaction,
            DbError::TxNotOpened => Label::DbTxNotOpened,
            DbError::CommitUnknown => Label::DbCommitUnknown,
            DbError::FileChanged => Label::DbFileChanged,
            DbError::WaitTable => Label::DbWaitTable,
            DbError::TxEndStopped { commit } => {
                let statement = if *commit { "COMMIT" } else { "ROLLBACK" }.to_string();
                let key = self.key_for(crate::app::action::Action::TxRollback, crate::keymap::Ctx::Nav);
                return self.i18n.msg(&Msg::DbTxEndStopped { statement, key }).to_string();
            }
            DbError::ApplyNotUndone => Label::DbApplyNotUndone,
            DbError::ApplyKept => Label::DbApplyKept,
            DbError::ApplyTxEnded => Label::DbApplyTxEnded,
            DbError::ApplyTxLeftOpen => Label::DbApplyTxLeftOpen,
            DbError::ApplyCommitted => Label::DbApplyCommitted,
            DbError::ApplyNotesOff => Label::DbApplyNotesOff,
            DbError::ApplyAnsiWarningsOff => Label::DbApplyAnsiWarningsOff,
            DbError::ApplyTriggers => Label::DbApplyTriggers,
            DbError::ValuesMayBeCut => Label::DbValuesMayBeCut,
            DbError::ApplyWarnings(w) if w.is_empty() => Label::DbApplyWarningsUnread,
            DbError::ApplyWarnings(w) => {
                return self.i18n.msg(&Msg::DbApplyWarnings { warnings: w.join("; ") }).to_string();
            }
            DbError::ReservedSavepoint => Label::DbReservedSavepoint,
            DbError::NotAPlainRead => Label::DbNotAPlainRead,
            DbError::NextTransactionSet => Label::DbNextTransactionSet,
            DbError::LockingRead => Label::DbLockingRead,
            DbError::TxWouldRollBack => Label::DbTxWouldRollBack,
            DbError::ResultHeld => Label::DbResultHeld,
            DbError::TextNotRead => Label::DbTextNotReadUnknown,
            DbError::PooledIdentity => Label::SessionPooledIdentity,
            DbError::StartupRefused(p) => {
                return self.i18n.msg(&Msg::DbStartupRefused { why: self.set_problem_text(p) }).to_string();
            }
            DbError::StartupReadOnly(block) => {
                let what = self.i18n.msg(&crate::app::safety::blocked_msg(block)).to_string();
                return self.i18n.msg(&Msg::DbStartupReadOnly { what }).to_string();
            }
            DbError::SessionSql { index, statement, error } => {
                let m = Msg::DbSessionSql {
                    index: (index + 1).to_string(),
                    error: self.db_error_text(error),
                    sql: crate::app::runlog::excerpt(statement, 60),
                };
                return self.i18n.msg(&m).to_string();
            }
            DbError::CancelNotTaken(CancelFailure::Refused) => Label::DbCancelRefused,
            // Why it could not be sent, in its own words (logged as they log it).
            DbError::CancelNotTaken(CancelFailure::NotSent(why)) => {
                return self.i18n.msg(&Msg::DbCancelNotSent { reason: self.db_error_text(why) }).to_string();
            }
            DbError::CancelNotTaken(CancelFailure::KeptSending) => Label::DbCancelKeptSending,
            DbError::CancelUnconfirmed => Label::DbCancelUnconfirmed,
            DbError::CancelNotTaken(CancelFailure::NotAnswered(d)) => {
                return self.i18n.msg(&Msg::DbCancelNotAnswered { elapsed: *d }).to_string();
            }
            DbError::CancelNotTaken(CancelFailure::StopPending(d)) => {
                return self.i18n.msg(&Msg::DbCancelStopPending { elapsed: *d }).to_string();
            }
            DbError::Locked => Label::DbLocked,
            DbError::NotFound => Label::DbNotFound,
            DbError::Ambiguous(kinds) => {
                use datarig_core::driver::ddl::ObjectKind as K;
                // The example names a kind the name has: the last, a routine or such rather than
                // the table the explorer shows already.
                let kind = match kinds.last() {
                    Some(K::Table) | None => "table",
                    Some(K::View) => "view",
                    Some(K::Procedure) => "procedure",
                    Some(K::Function) => "function",
                    Some(K::Trigger) => "trigger",
                    Some(K::Event) => "event",
                }
                .to_string();
                let kinds: Vec<String> = kinds
                    .iter()
                    .map(|k| {
                        self.i18n
                            .label(match k {
                                K::Table => Label::DbKindTable,
                                K::View => Label::DbKindView,
                                K::Procedure => Label::DbKindProcedure,
                                K::Function => Label::DbKindFunction,
                                K::Trigger => Label::DbKindTrigger,
                                K::Event => Label::DbKindEvent,
                            })
                            .to_string()
                    })
                    .collect();
                return self.i18n.msg(&Msg::DbAmbiguous { kinds: kinds.join(", "), kind }).to_string();
            }
            DbError::DefinitionHidden => Label::DbDefinitionHidden,
            DbError::DefinitionNotGiven => Label::DbDefinitionNotGiven,
            DbError::ReferenceHidden => Label::DbReferenceHidden,
            DbError::NotAName => Label::DbNotAName,
            DbError::NoDatabase => Label::DbNoDatabase,
            DbError::KindUnsupported(kind) => {
                return self.i18n.msg(&Msg::DbKindUnsupported { kind: kind.clone() }).to_string();
            }
            DbError::TlsRequired => Label::DbTlsRequired,
            DbError::Tls(p) => return self.tls_problem_text(p),
            DbError::VersionUnsupported { server, needed } => {
                return self
                    .i18n
                    .msg(&Msg::DbVersionUnsupported { server: server.clone(), needed: needed.clone() })
                    .to_string();
            }
            DbError::EngineUnconfirmed { greeting } => {
                return self.i18n.msg(&Msg::EngineUnconfirmed { greeting: greeting.clone() }).to_string();
            }
            DbError::MonitorUnsupported(server) => {
                return self.i18n.msg(&Msg::DbMonitorUnsupported { server: server.clone() }).to_string();
            }
            DbError::MonitorNeeds(grant) => {
                return self.i18n.msg(&Msg::DbMonitorNeeds { grant: (*grant).to_string() }).to_string();
            }
            DbError::AuthUnsupported(name) => {
                return self.i18n.msg(&Msg::DbAuthUnsupported { name: name.clone() }).to_string();
            }
            DbError::AccessDenied(message) => {
                return self.i18n.msg(&Msg::DbAccessDenied { message: message.clone() }).to_string();
            }
            DbError::KeyRetrievalRefused => Label::DbKeyRetrievalRefused,
            DbError::PasswordNeeded => Label::DbPasswordNeeded,
            DbError::UnfinishedTransaction => Label::DbUnfinishedTransaction,
            DbError::OldFilesBeside(astray) => {
                return self.i18n.msg(&super::super::file_gone::not_opened(astray)).to_string();
            }
            DbError::FileAstray { astray, committed: true } => {
                return self.i18n.msg(&super::super::file_gone::committed(astray)).to_string();
            }
            DbError::FileAstray { astray, committed: false } => {
                return self.i18n.msg(&super::super::file_gone::refused(astray)).to_string();
            }
            DbError::WriteUnknown(error) => {
                return self.i18n.msg(&Msg::DbWriteUnknown { error: error.clone() }).to_string();
            }
            DbError::ServerKeyInvalid => Label::DbServerKeySentInvalid,
            DbError::ServerKeyFile { path, fault: None } => {
                return self.i18n.msg(&Msg::DbServerKeyInvalid { path: path.clone() }).to_string();
            }
            DbError::ServerKeyPathRelative(path) => {
                return self.i18n.msg(&Msg::DbServerKeyRelative { path: path.clone() }).to_string();
            }
            DbError::DatabaseFile { path, refused } => return self.database_file_text(path, *refused),
            DbError::PasswordTooLong { max } => {
                return self.i18n.msg(&Msg::DbPasswordTooLong { max: max.to_string() }).to_string();
            }
            DbError::ServerKeyFile { path, fault: Some(f) } => {
                self.error_log().record("db.server_key", f);
                let error = self.i18n.msg(&persist::fault_reason(f)).to_string();
                return self.i18n.msg(&Msg::DbServerKeyUnreadable { path: path.clone(), error }).to_string();
            }
            DbError::NotRepeatable(r) => return self.i18n.msg(&crate::app::pages::why(r)).to_string(),
            DbError::Settings(f) => {
                self.error_log().record("db.settings", f);
                match f.kind {
                    // What to do about it: such a connection may have worked in an earlier version.
                    FaultKind::ServerUnclear => Label::DbServerUnclear,
                    FaultKind::HostUnclear => Label::DbHostUnclear,
                    _ => Label::DbSettings,
                }
            }
            DbError::Transport(e) => return self.dial_error_text(e),
            DbError::Connection(f) => {
                self.error_log().record("db.connection", f);
                network_reason(&f.kind)
            }
        };
        self.i18n.label(label).to_string()
    }

    /// Why the database file `path` was not opened, in words.
    fn database_file_text(&self, path: &str, refused: Refused) -> String {
        let why = match refused {
            Refused::Empty => return self.i18n.label(Label::DbFileNone).to_string(),
            Refused::NotUtf8 => Label::DbFileNotUtf8,
            Refused::Uri => Label::ValidateFileUri,
            Refused::Relative => Label::DbFileRelative,
            Refused::TooLong => Label::ValidateFileTooLong,
            Refused::NotFound => Label::DbFileNotFound,
            Refused::NotAFile => Label::DbFileNotAFile,
            Refused::Unreadable(_) => Label::DbFileUnreadable,
            Refused::Replaced => Label::DbFileReplacedNow,
        };
        let why = self.i18n.label(why).to_string();
        self.i18n.msg(&Msg::DbFileRefused { path: path.to_string(), why }).to_string()
    }

    /// Why a TLS connection was not made, in words; a fault's detail goes to the error log.
    pub(in crate::app) fn tls_problem_text(&self, p: &TlsProblem) -> String {
        let log = |f: &datarig_core::fault::Fault| self.error_log().record("db.tls", f);
        let file_name = |f: TlsFile| {
            let label = match f {
                TlsFile::Ca => Label::TlsFileCa,
                TlsFile::Cert => Label::TlsFileCert,
                TlsFile::Key => Label::TlsFileKey,
            };
            self.i18n.label(label).to_string()
        };
        // A path that the connection string names.
        let shown = |path: &str| {
            let hidden = self.barrier.holds(path) || datarig_core::profile::dsn::secret_of_field(path).is_some();
            if hidden { HIDDEN_DSN.to_string() } else { path.to_string() }
        };
        let msg: Msg = match p {
            // Never the word itself: a password may have been written there.
            TlsProblem::UnknownMode(_) => Msg::TlsUnknownMode { mode: UNSHOWN.to_string() },
            TlsProblem::DsnUnreadable => Label::TlsDsnUnreadable.into(),
            TlsProblem::NeedsCaFile => Label::TlsNeedsCa.into(),
            TlsProblem::CertWithoutKey => Label::TlsCertWithoutKey.into(),
            TlsProblem::KeyWithoutCert => Label::TlsKeyWithoutCert.into(),
            TlsProblem::PathRelative { file, path } => {
                Msg::TlsPathRelative { file: file_name(*file), path: shown(path) }
            }
            TlsProblem::File { file, path, problem } => {
                let (file, path) = (file_name(*file), shown(path));
                match problem {
                    FileProblem::Unreadable(f) => {
                        log(f);
                        let error = self.i18n.msg(&persist::fault_reason(f)).to_string();
                        Msg::TlsFileUnreadable { file, path, error }
                    }
                    FileProblem::NoCertificate => Msg::TlsFileNoCertificate { file, path },
                    FileProblem::NoKey => Msg::TlsFileNoKey { path },
                    FileProblem::Encrypted => Msg::TlsKeyEncrypted { path },
                    FileProblem::Invalid(f) => {
                        log(f);
                        Msg::TlsFileInvalid { file, path }
                    }
                }
            }
            TlsProblem::Unsupported => Label::TlsUnsupported.into(),
            TlsProblem::Untrusted => Label::TlsUntrusted.into(),
            TlsProblem::NameMismatch { host } => Msg::TlsNameMismatch { host: host.clone() },
            TlsProblem::HostNotCheckable { host } => Msg::TlsHostNotCheckable { host: host.clone() },
            TlsProblem::NotForServer => Label::TlsNotForServer.into(),
            TlsProblem::Expired => Label::TlsExpired.into(),
            TlsProblem::NotYetValid => Label::TlsNotYetValid.into(),
            TlsProblem::Revoked => Label::TlsRevoked.into(),
            TlsProblem::ClientCertRejected => Label::TlsClientCertRejected.into(),
            TlsProblem::PasswordUnverified => Label::TlsPasswordUnverified.into(),
            TlsProblem::SystemRoots(f) => {
                log(f);
                Label::TlsSystemRoots.into()
            }
            TlsProblem::Handshake(f) => {
                log(f);
                Label::TlsHandshake.into()
            }
        };
        self.i18n.msg(&msg).to_string()
    }

    /// A failure of the transport a session reaches its server through (a tunnel),
    /// in words; the far end's message or the fault's detail goes to the error log.
    pub(in crate::app) fn dial_error_text(&self, e: &DialError) -> String {
        let log = |f: &datarig_core::fault::Fault| self.error_log().record("db.transport", f);
        let msg = match e {
            DialError::NotOpen => return self.i18n.label(Label::DialNotOpen).to_string(),
            DialError::Timeout(d) => Msg::DialTimeout { elapsed: *d },
            DialError::Refused { host, port, reason, detail } => {
                let target = format!("{host}:{port}");
                // The far end's message may be empty: the target and the reason say what it was.
                let text = format!(
                    "{target} refused ({reason:?}){}",
                    if detail.is_empty() { String::new() } else { format!(": {detail}") }
                );
                log(&datarig_core::fault::Fault::other(text));
                match reason {
                    Refusal::Prohibited => Msg::DialProhibited { target },
                    Refusal::Unreachable => Msg::DialUnreachable { target },
                    Refusal::Other => Msg::DialRefused { target },
                }
            }
            // Reaching the far end failed: worded (and logged) as a connection failure is.
            DialError::Failed(f) => return self.db_error_text(&DbError::Connection(f.clone())),
        };
        self.i18n.msg(&msg).to_string()
    }
}

/// A network failure (connecting to a server or a bastion) in words: refused, cut, timed out,
/// unreachable, a name that does not resolve; anything else is a connection failure whose
/// detail is in `errors.log`. Never a file system wording.
pub(in crate::app) fn network_reason(kind: &FaultKind) -> Label {
    use std::io::ErrorKind as K;
    match kind {
        FaultKind::HostNotFound => Label::DbHostNotFound,
        FaultKind::Io(K::ConnectionRefused) => Label::DbRefused,
        FaultKind::Io(
            K::ConnectionReset | K::ConnectionAborted | K::BrokenPipe | K::UnexpectedEof | K::NotConnected,
        ) => Label::DbCut,
        FaultKind::Io(K::TimedOut) => Label::DbTimedOut,
        FaultKind::Io(K::HostUnreachable | K::NetworkUnreachable | K::NetworkDown | K::AddrNotAvailable) => {
            Label::DbUnreachable
        }
        _ => Label::DbConnection,
    }
}

/// How a fact that shows a login may write is named.
fn write_fact(fact: datarig_core::driver::WriteFact) -> Label {
    use datarig_core::driver::WriteFact as F;
    match fact {
        F::ServerPermission => Label::WriteFactServerPermission,
        F::ServerRole => Label::WriteFactServerRole,
        F::ServerGrant => Label::WriteFactServerGrant,
        F::LinkedServer => Label::WriteFactLinkedServer,
        F::DatabaseAccessUnknown => Label::WriteFactDatabaseAccessUnknown,
        F::DatabasesHidden => Label::WriteFactDatabasesHidden,
        F::DatabasePermission => Label::WriteFactDatabasePermission,
        F::DatabaseRole => Label::WriteFactDatabaseRole,
        F::Grant => Label::WriteFactGrant,
        F::Owned => Label::WriteFactOwned,
    }
}
