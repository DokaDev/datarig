//! MariaDB's row of the registry. Its profiles use MySQL's URL form and session presets, and
//! a form row and icon of their own.

use super::mysql_family::{
    DEFAULT_MODE, FAMILY_FORM, FamilyCancel, FamilyCatalogue, FamilyDdl, FamilyExport, FamilyFilter, FamilySession,
    FamilySort, FamilyText, FamilyTx, FamilyValues, family_classifier, family_filter_calls, family_read_only_calls,
};
use super::{EngineId, EngineSpec, Fact, FilterCalls, MYSQL_FAMILY, RiskRules, Support, Transport, Why};
use crate::driver::Hierarchy;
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
    // Its collations and row locks differ from MySQL's.
    edit: Fact::No(Why::NotBuilt),
    catalogue: &FamilyCatalogue,
    ddl: Fact::Known(&FamilyDdl),
    sort: &FamilySort,
    filter: Fact::Known(&FamilyFilter),
    // Its plans are shaped otherwise than MySQL's tree.
    plan: Fact::No(Why::NotBuilt),
    // Its system tables differ from MySQL's: its probe is refused at any version.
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
