//! SQL Server's edits. Not built yet: the writer offers no way of finding a row, and writes
//! nothing.

use super::{ColumnInfo, EditSql, Exactness, Inexact, Offer, Scope, Value};
use crate::edit::plan::Where;
use crate::edit::target::{TableColumn, TableRef};
use crate::sql::dialect::{Dialect, Language};

pub struct Mssql;

/// The catalogue's type `ty` without its length. Not built yet: as it is.
fn base_of(ty: &str) -> String {
    ty.to_string()
}

/// A date and time as ISO 8601 writes it. Not built yet: as it is.
fn iso(v: &str) -> String {
    v.to_string()
}

impl EditSql for Mssql {
    fn offers(&self) -> &'static [Offer] {
        &[]
    }

    fn edit_format(&self) -> crate::driver::EditFormat {
        crate::driver::EditFormat::Mssql
    }

    fn exactness(&self, _: &ColumnInfo) -> Exactness {
        Exactness::Inexact(Inexact::Unknown)
    }

    fn language(&self) -> Language {
        Language::Sql(Dialect::Mssql)
    }

    fn refuses_triggers(&self) -> bool {
        false
    }

    fn table(&self, _: &TableRef) -> String {
        String::new()
    }

    fn column(&self, _: &str) -> String {
        String::new()
    }

    fn value(&self, _: &TableColumn, _: &Value) -> String {
        String::new()
    }

    fn eq_exact(&self, _: &TableColumn, _: Option<&str>) -> String {
        String::new()
    }

    fn count(&self, _: &TableRef, _: &Where) -> String {
        String::new()
    }

    fn check(&self, _: &TableRef, _: &Where) -> String {
        String::new()
    }

    fn check_hint(&self) -> &'static str {
        ""
    }

    fn update(&self, _: &TableRef, _: &[(&TableColumn, String)], _: &Where, _: Scope) -> Option<String> {
        None
    }

    fn delete(&self, _: &TableRef, _: &Where, _: Scope) -> Option<String> {
        None
    }

    fn tails(&self) -> &'static [&'static str] {
        &[""]
    }

    fn insert(&self, _: &TableRef, _: &[(&TableColumn, String)]) -> String {
        String::new()
    }
}

#[cfg(test)]
mod tests;
