//! A result's columns that hold JSON documents though their type is text (MariaDB's JSON, a
//! `LONGTEXT` with its own `json_valid` check): marked from the profile's key catalogue
//! ([`KeyCatalog::json`]) when a result comes and when the catalogue does, so console results,
//! copies and exports treat them as JSON as table tabs do. Their kind stays text. A column the
//! catalogue does not know (not read yet, failed, or read before the check was added) stays
//! text: only an exact check marks. Only a result read under the tab's binding as it is now is
//! marked: rows a tab kept when it was bound to another profile or database are another
//! server's, which this catalogue does not describe.
//!
//! [`KeyCatalog::json`]: datarig_core::driver::KeyCatalog::json

use super::tabs::TabId;
use super::{App, Results};
use datarig_core::driver::ValueKind;

impl App {
    /// Tab `id`'s results (the one shown and those of a run's other statements): their text
    /// columns the catalogue says hold JSON documents are shown, copied and exported as JSON.
    pub(super) fn json_columns_mark(&mut self, id: TabId) {
        let Some(t) = self.tabs.get(id) else { return };
        let Some(keys) = self.tab_keys(t).catalog() else { return };
        let database = self.other_database(t);
        let json = |rs: &crate::widgets::grid::ResultSet| -> Vec<usize> {
            if !rs.edit.read_under(t.binding, database) {
                return Vec::new();
            }
            let marked = |m: &datarig_core::driver::ColumnMeta| {
                !m.json && m.kind == ValueKind::Text && keys.json(m.origin.as_ref())
            };
            rs.columns.iter().enumerate().filter(|(_, c)| marked(&c.meta)).map(|(i, _)| i).collect()
        };
        let shown = match &t.results {
            Results::Rows(rs) => json(rs),
            _ => Vec::new(),
        };
        let steps: Vec<(super::tabs::ResultKey, Vec<usize>)> =
            t.exec.steps.iter().map(|(i, s)| (*i, json(&s.rs))).filter(|(_, c)| !c.is_empty()).collect();
        if shown.is_empty() && steps.is_empty() {
            return;
        }
        let Some(t) = self.tabs.get_mut(id) else { return };
        if let Results::Rows(rs) = &mut t.results {
            for c in shown {
                rs.columns[c].meta.json = true;
            }
        }
        for (i, columns) in steps {
            if let Some(s) = t.exec.steps.get_mut(&i) {
                for c in columns {
                    s.rs.columns[c].meta.json = true;
                }
            }
        }
    }

    /// The key catalogue of a profile came: every tab's results are marked by it.
    pub(super) fn json_columns_mark_all(&mut self) {
        let ids: Vec<TabId> = self.tabs.iter().map(|t| t.id).collect();
        for id in ids {
            self.json_columns_mark(id);
        }
    }
}
