//! MariaDB's edits: the family's writer ([`super::mysql::Family`]) in MariaDB's dialect, text
//! compared byte for byte under `utf8mb4_nopad_bin` (every supported version has it, where
//! `utf8mb4_0900_bin` is only in some), and a locking read that fails at once (`FOR UPDATE
//! NOWAIT`: 10.3 and later have it, and 10.6 is the oldest the driver serves).

use super::mysql::{Family, MODE};
use crate::sql::dialect::Dialect;

/// MariaDB's writer.
pub struct MariaDb;

impl Family for MariaDb {
    fn dialect(&self) -> Dialect {
        Dialect::MariaDb(MODE)
    }

    fn binary(&self) -> &'static str {
        "utf8mb4_nopad_bin"
    }

    fn nowait(&self) -> bool {
        true
    }

    fn server(&self) -> &'static str {
        "CONCAT(@@GLOBAL.server_id, ' ', @@GLOBAL.hostname, ' ', @@GLOBAL.port)"
    }

    fn settings(&self) -> &'static [&'static str] {
        &["check_constraint_checks"]
    }

    fn variables(&self) -> &'static str {
        "SELECT CONCAT('@', v.VARIABLE_NAME), CONVERT(v.VARIABLE_VALUE USING utf8mb4) FROM information_schema.USER_VARIABLES v"
    }

    fn format(&self) -> crate::driver::EditFormat {
        crate::driver::EditFormat::MariaDb
    }
}
