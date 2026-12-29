//! What a monitor may do to the other sessions of a SQL Server, and what its views call things.

use crate::engine::{
    AgeOf, ApplierName, ChannelWords, Charts, LagBytes, LastMessage, MonitorRules, MonitorTerms, ReceiverName,
    ReplicaWho, ReplicationTerms, RoleWords, Routes, SessionIdName, VersionLine, WaitsAsked, Why,
};
use crate::monitor::action::{
    ActionKind, ActionRoute, ActionTarget, Ask, Denied, Guidance, MSSQL_KILL_DENIED, NativeError, Refusal, Via, Warning,
};
use crate::monitor::{Flavour, MonitorFormat, SessionKind, SessionRow, Tx};

/// SQL Server's monitor rules (its registry row's).
pub static MSSQL_MONITOR: &dyn MonitorRules = &MssqlMonitorRules;

struct MssqlMonitorRules;

/// Ending a session (`KILL`) needs this permission, for the login's own sessions too.
static MSSQL_ROUTES: Routes = Routes {
    standard: ActionRoute {
        flavour: Flavour::Standard,
        fallback: None,
        guidance: Guidance { grants: &["ALTER ANY CONNECTION"], service_users: &[] },
    },
    providers: &[],
};

const MSSQL_TERMS: MonitorTerms = MonitorTerms {
    session_id: SessionIdName::Id,
    role: RoleWords::NotSaid,
    version_line: VersionLine::UpToBuild,
    waits_asked: WaitsAsked::All,
    charts: Charts::States,
    start_in_seconds: false,
    age_of: AgeOf::Batch,
    wait_names_alone: true,
    locks_with_sessions: true,
    reads_replication: false,
    end_says_rollback: true,
    // Not read on SQL Server: its view says so, with none of these.
    replication: ReplicationTerms {
        channels: ChannelWords::Named,
        receiver: ReceiverName::Receiver,
        last_message: LastMessage::Message,
        receiver_line_always: false,
        applier: ApplierName::Applier,
        applied_on_applier_line: false,
        zero_lag_note: false,
        lag_bytes: LagBytes::Behind,
        replica: ReplicaWho::ClientUserState,
    },
};

/// Whether `f` is SQL Server's.
fn own(f: &MonitorFormat) -> bool {
    match f {
        MonitorFormat::SqlServer(_) => true,
        MonitorFormat::Postgres(_) | MonitorFormat::MySql(_) | MonitorFormat::MariaDb(_) => false,
    }
}

impl MonitorRules for MssqlMonitorRules {
    fn reads(&self, f: &MonitorFormat) -> bool {
        own(f)
    }

    /// Always on its own servers.
    fn acts(&self, f: &MonitorFormat) -> Result<(), Why> {
        if own(f) { Ok(()) } else { Err(Why::EnginesDisagree) }
    }

    /// Never on its own servers: the check and the `KILL` are one batch, so one server runs both.
    fn unconfirmed(&self, f: &MonitorFormat) -> bool {
        !own(f)
    }

    fn performance_schema_off(&self, _: &MonitorFormat) -> bool {
        false
    }

    fn cancels_by_query(&self, _: &MonitorFormat) -> bool {
        false
    }

    /// No: `KILL` ends a session, and no command stops only the statement of another one.
    fn cancels(&self) -> bool {
        false
    }

    /// By when its connection opened and when it logged in, both.
    fn identifies(&self, f: &MonitorFormat, row: &SessionRow) -> bool {
        own(f) && row.key.started.is_some() && row.thread.is_some()
    }

    /// The list is read only by a login that sees every session: the server's own have no
    /// connection, and a client's without one, or without a login, is logging in or closing.
    fn unidentified(&self, row: &SessionRow) -> Refusal {
        match row.kind {
            SessionKind::Background(_) => Refusal::Background,
            _ => Refusal::LoggingIn,
        }
    }

    fn end_needs_start(&self) -> bool {
        false
    }

    fn pooled(&self, f: &MonitorFormat) -> bool {
        !own(f)
    }

    /// A dialog, which says what a rollback holds up when a transaction is open or may be.
    fn ask(&self, _: &MonitorFormat, row: &SessionRow, _: ActionKind) -> Ask {
        let warnings = if row.tx == Tx::None { Vec::new() } else { vec![Warning::RollbackTakesLong] };
        Ask::Modal { warnings }
    }

    fn routes(&self) -> &'static Routes {
        &MSSQL_ROUTES
    }

    fn denied(&self, f: &MonitorFormat, _: &ActionTarget, _: Via, e: NativeError) -> Option<Denied> {
        match e {
            NativeError::Mssql { number: MSSQL_KILL_DENIED } if own(f) => {
                Some(Denied::OnlyGrant(MSSQL_ROUTES.standard.guidance.grants))
            }
            NativeError::Mssql { .. } | NativeError::MySql { .. } | NativeError::Pg { .. } => None,
        }
    }

    fn terms(&self) -> &'static MonitorTerms {
        &MSSQL_TERMS
    }
}
