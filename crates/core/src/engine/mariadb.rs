//! MariaDB's row of the registry. Its profiles use MySQL's URL form and session presets, and
//! a form row and icon of their own.

use super::mysql_family::{
    DEFAULT_MODE, FAMILY_FORM, FamilyCancel, FamilyCatalogue, FamilyDdl, FamilyExport, FamilyFilter, FamilySession,
    FamilySort, FamilyText, FamilyTx, FamilyValues, family_classifier, family_duplicates_choice, family_filter_calls,
    family_read_only_calls,
};
use super::{
    ApplierName, ChannelWords, Charts, LagBytes, LastMessage, ReceiverName, ReplicaWho, ReplicationTerms, RoleWords,
    SessionIdName, VersionLine, WaitsAsked,
};
use super::{
    EditRules, EngineFacts, EngineId, EngineSpec, Fact, FilterCalls, MYSQL_FAMILY, MonitorRules, MonitorTerms,
    PlanRules, RiskRules, Routes, ServerFacts, Support, Transport, Why,
};
use crate::driver::{EditFormat, ExplainFormat, Hierarchy};
use crate::monitor::action::{ActionKind, ActionRoute, ActionTarget, Ask, Denied, Guidance, NativeError, Via, Warning};
use crate::monitor::{Flavour, MonitorFormat, SessionRow};
use crate::profile::dsn::Scheme;
use crate::sql::dialect::{Dialect, Language};
use crate::sql::risk::Classifier;
use crate::sql::risk::mysql::Judged;

pub static SPEC: EngineSpec = EngineSpec {
    id: EngineId::MariaDb,
    key: "mariadb",
    aliases: &[],
    family: MYSQL_FAMILY,
    url_schemes: &["mariadb"],
    transport: Transport::Network { scheme: Scheme::MySql, ssh: true },
    preset_key: "mysql",
    form_key: "mariadb",
    hierarchy: Hierarchy::SchemaOnly,
    language: Language::Sql(Dialect::MariaDb(DEFAULT_MODE)),
    form: FAMILY_FORM,
    text: &FamilyText,
    risk: &MariadbRisk,
    tx: &FamilyTx,
    session: &FamilySession,
    cancel: &FamilyCancel,
    values: &FamilyValues { offsets_since: None },
    export: Fact::Known(&FamilyExport),
    edit: Fact::Known(&MariadbEdits),
    catalogue: &FamilyCatalogue,
    ddl: Fact::Known(&FamilyDdl),
    sort: &FamilySort,
    filter: Fact::Known(&FamilyFilter),
    plan: Fact::Known(&MariadbPlan),
    // Its system tables differ from MySQL's: its probe is refused at any version. Its rules
    // ([`MARIADB_MONITOR`]) come here with its probe.
    monitor: Fact::No(Why::NotBuilt),
};

/// How MariaDB's statements are judged: the family's classifier of the text's dialect
/// ([`family_classifier`]), which reads a MariaDB session's text with its engine's lists.
struct MariadbRisk;

impl RiskRules for MariadbRisk {
    fn new_classifier(&self, d: Dialect, j: Judged) -> Classifier {
        family_classifier(d, j)
    }

    fn read_only_calls(&self) -> Support {
        family_read_only_calls()
    }

    /// Never: the family's results are not checked for their text style.
    fn rerun_style(&self, _: &str) -> Option<bool> {
        None
    }

    fn filter_calls(&self) -> FilterCalls {
        family_filter_calls()
    }

    /// Always: MariaDB runs what the comment holds.
    fn refuses_m_bang(&self, _: Judged) -> bool {
        true
    }
}

/// Which edits MariaDB's servers take.
struct MariadbEdits;

impl EditRules for MariadbEdits {
    /// MariaDB's own form ([`EditFormat::MariaDb`]) on every version of a server whose greeting
    /// names MariaDB, known or not: the form needs nothing a supported version (10.6 on) lacks.
    fn writer(&self, f: &ServerFacts) -> Fact<EditFormat> {
        match &f.detail {
            EngineFacts::MySql(_) | EngineFacts::MariaDb(_) => Fact::Known(EditFormat::MariaDb),
            // Never the facts of a MariaDB greeting.
            EngineFacts::Postgres(_) | EngineFacts::Sqlite(_) => Fact::Unknown(Why::EnginesDisagree),
        }
    }

    /// The family's choice ([`family_duplicates_choice`]) with MariaDB's writer.
    fn duplicates_choice(
        &self,
        structure_by: Option<&ServerFacts>,
        applied_by: Option<&ServerFacts>,
        format: EditFormat,
    ) -> Support {
        family_duplicates_choice(|f| self.writer(f), structure_by, applied_by, format)
    }
}

/// Which plan format MariaDB's servers give.
struct MariadbPlan;

impl PlanRules for MariadbPlan {
    /// MariaDB's JSON (`EXPLAIN FORMAT=JSON`) on every version of a server whose greeting names
    /// MariaDB, known or not: every supported version has it.
    fn format(&self, f: &ServerFacts) -> Fact<ExplainFormat> {
        match &f.detail {
            EngineFacts::MySql(_) | EngineFacts::MariaDb(_) => Fact::Known(ExplainFormat::MariaDbJson),
            // Never the facts of a MariaDB greeting.
            EngineFacts::Postgres(_) | EngineFacts::Sqlite(_) => Fact::Unknown(Why::EnginesDisagree),
        }
    }
}

/// MariaDB's monitor rules. Not in its registry row yet (its probe is not built, so no
/// MariaDB format is read); once it is, the monitor's views read MariaDB and every action on
/// another session is still refused ([`MonitorRules::acts`]), before anything is sent.
pub static MARIADB_MONITOR: &dyn MonitorRules = &MariadbMonitorRules;

/// What a monitor may do to the other sessions of MariaDB's servers: nothing yet.
struct MariadbMonitorRules;

/// What the monitor's views call things on MariaDB's servers: connections by id, the role by
/// `read_only`, the version with its product's name, starts to the millisecond
/// (`PROCESSLIST.TIME_MS`), replication connections by name with their I/O and SQL threads.
const MARIADB_TERMS: MonitorTerms = MonitorTerms {
    session_id: SessionIdName::Id,
    role: RoleWords::ReadOnlyFlag,
    version_line: VersionLine::NumberThenProduct,
    waits_asked: WaitsAsked::All,
    charts: Charts::StatementsAndCommands,
    start_in_seconds: false,
    end_says_rollback: false,
    replication: ReplicationTerms {
        channels: ChannelWords::Named,
        receiver: ReceiverName::Receiver,
        last_message: LastMessage::Heartbeat,
        receiver_line_always: true,
        applier: ApplierName::Applier,
        applied_on_applier_line: true,
        zero_lag_note: true,
        lag_bytes: LagBytes::Fetched,
        replica: ReplicaWho::ClientUserState,
    },
};

/// MariaDB's action route: `KILL`, which needs `CONNECTION ADMIN` (or `SUPER`) for other
/// accounts' sessions. No provider's procedures: no action is sent.
static MARIADB_ROUTES: Routes = Routes {
    standard: ActionRoute {
        flavour: Flavour::Standard,
        fallback: None,
        guidance: Guidance { grants: &["CONNECTION ADMIN"], service_users: &[] },
    },
    providers: &[],
};

/// Every question but [`MonitorRules::reads`] and [`MonitorRules::acts`] answers on the side
/// that offers and sends nothing: none of them is asked while `acts` refuses.
impl MonitorRules for MariadbMonitorRules {
    fn reads(&self, f: &MonitorFormat) -> bool {
        match f {
            MonitorFormat::MariaDb(_) => true,
            MonitorFormat::Postgres(_) | MonitorFormat::MySql(_) => false,
        }
    }

    /// Never yet: cancelling and ending other sessions is not built.
    fn acts(&self, f: &MonitorFormat) -> Result<(), Why> {
        match f {
            MonitorFormat::MariaDb(_) => Err(Why::NotBuilt),
            MonitorFormat::Postgres(_) | MonitorFormat::MySql(_) => Err(Why::EnginesDisagree),
        }
    }

    /// Always: the monitor connection's own check is not built.
    fn unconfirmed(&self, _: &MonitorFormat) -> bool {
        true
    }

    /// Never: how a session is told apart from a later one is not built.
    fn identifies(&self, _: &MonitorFormat, _: &SessionRow) -> bool {
        false
    }

    /// Yes: the stricter side.
    fn end_needs_start(&self) -> bool {
        true
    }

    /// Always: the connection is not known to reach the server directly.
    fn pooled(&self, _: &MonitorFormat) -> bool {
        true
    }

    /// A dialog with every warning of the family's servers and of a pooler.
    fn ask(&self, _: &MonitorFormat, _: &SessionRow, _: ActionKind) -> Ask {
        Ask::Modal {
            warnings: vec![
                Warning::WeakIdentity,
                Warning::MySqlMaintenance,
                Warning::MySqlMayLeaveHalfDone,
                Warning::MySqlTerminateKeepsNonTx,
                Warning::PoolerSharedBackend,
            ],
        }
    }

    fn routes(&self) -> &'static Routes {
        &MARIADB_ROUTES
    }

    /// Never read: no action is sent.
    fn denied(&self, _: &MonitorFormat, _: &ActionTarget, _: Via, _: NativeError) -> Option<Denied> {
        None
    }

    fn terms(&self) -> &'static MonitorTerms {
        &MARIADB_TERMS
    }
}
