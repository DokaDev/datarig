//! A result's columns that hold JSON documents though their type is text (MariaDB's JSON, a
//! `LONGTEXT` with its own `json_valid` check): marked from the profile's key catalogue
//! ([`KeyCatalog::json`]) when a result comes and when the catalogue does, so console results,
//! copies and exports treat them as JSON as table tabs do. Their kind stays text. A column the
//! catalogue does not know (not read yet, failed, or read before the check was added) stays
//! text: only an exact check marks. Where the server may keep the checks from the user
//! ([`KeyCatalog::json_unsure`]: privileges on the table alone), the table's own keys are asked for
//! on the metadata session, once for each table until the catalogue is read again, when a result
//! outside a table tab has such a column; it stays text until they come, or when they do not. Only
//! a result read under the tab's binding as it is now is marked: rows a tab kept when it was bound
//! to another profile or database are another server's, which this catalogue does not describe.
//!
//! [`KeyCatalog::json`]: datarig_core::driver::KeyCatalog::json

use super::tabs::TabId;
use super::{App, Results};
use datarig_core::driver::keys::OrderKeys;
use datarig_core::driver::{ColumnMeta, DbCommand, DbError, ValueKind};
use datarig_core::profile::ProfileId;
use std::collections::{BTreeSet, HashMap};

/// The tables asked whether their text columns hold JSON documents, since each profile's key
/// catalogue was read: by profile, schema and table as that catalogue names them.
#[derive(Default)]
pub(super) struct JsonAsks(HashMap<(ProfileId, String, String), JsonAsk>);

struct JsonAsk {
    /// The request (`DbCommand::LoadTableKeys`) that asked.
    request: u64,
    /// The columns that do; empty until the answer comes, and when it failed.
    columns: Vec<String>,
}

impl JsonAsks {
    /// Profile `id`'s catalogue was read again: its tables may have changed.
    pub(super) fn forget(&mut self, id: ProfileId) {
        self.0.retain(|(p, ..), _| *p != id);
    }

    /// Whether `request` on profile `id`'s metadata session is one of these.
    pub(super) fn asked(&self, id: ProfileId, request: u64) -> bool {
        self.0.iter().any(|((p, ..), a)| *p == id && a.request == request)
    }
}

impl App {
    /// Tab `id`'s results (the one shown and those of a run's other statements): their text
    /// columns the catalogue says hold JSON documents are shown, copied and exported as JSON.
    pub(super) fn json_columns_mark(&mut self, id: TabId) {
        let Some(t) = self.tabs.get(id) else { return };
        let Some(keys) = self.tab_keys(t).catalog() else { return };
        let database = self.other_database(t);
        // A table tab has its table's keys read for itself.
        let asker = t.profile.filter(|p| !t.is_table() && database.is_none() && self.structure_on(*p));
        let mut ask: BTreeSet<(String, String)> = BTreeSet::new();
        let mut holds = |m: &ColumnMeta| {
            if keys.json(m.origin.as_ref()) {
                return true;
            }
            let (Some(p), Some((schema, table, column))) = (asker, keys.json_unsure(m.origin.as_ref())) else {
                return false;
            };
            let key = (p, schema.to_string(), table.to_string());
            if let Some(a) = self.json_asks.0.get(&key) {
                return a.columns.iter().any(|c| c == column);
            }
            ask.insert((key.1, key.2));
            false
        };
        let mut json = |rs: &crate::widgets::grid::ResultSet| -> Vec<usize> {
            if !rs.edit.read_under(t.binding, database) {
                return Vec::new();
            }
            let mut marked = |m: &ColumnMeta| !m.json && m.kind == ValueKind::Text && holds(m);
            rs.columns.iter().enumerate().filter(|(_, c)| marked(&c.meta)).map(|(i, _)| i).collect()
        };
        let shown = match &t.results {
            Results::Rows(rs) => json(rs),
            _ => Vec::new(),
        };
        let steps: Vec<(super::tabs::ResultKey, Vec<usize>)> =
            t.exec.steps.iter().map(|(i, s)| (*i, json(&s.rs))).filter(|(_, c)| !c.is_empty()).collect();
        if let Some(p) = asker {
            for (schema, table) in ask {
                self.json_columns_ask(p, schema, table);
            }
        }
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

    /// Ask profile `id`'s metadata session which columns of `schema.table` hold JSON documents.
    fn json_columns_ask(&mut self, id: ProfileId, schema: String, table: String) {
        if self.conns.get(id).is_none_or(|c| c.meta.is_none()) {
            return;
        }
        self.order_keys_seq += 1;
        let request = self.order_keys_seq;
        self.send_meta(id, DbCommand::LoadTableKeys { id: request, schema: schema.clone(), table: table.clone() });
        self.json_asks.0.insert((id, schema, table), JsonAsk { request, columns: Vec::new() });
    }

    /// The answer to `request` of [`App::json_columns_ask`]: a failure leaves the columns text.
    pub(super) fn json_columns_answered(&mut self, id: ProfileId, request: u64, result: Result<OrderKeys, DbError>) {
        let ask = self.json_asks.0.iter_mut().find(|((p, ..), a)| *p == id && a.request == request);
        let (Some((_, ask)), Ok(keys)) = (ask, result) else { return };
        ask.columns = keys.columns.into_iter().flatten().filter(|c| c.json).map(|c| c.name).collect();
        self.json_columns_mark_all();
    }

    /// The key catalogue of a profile came: every tab's results are marked by it.
    pub(super) fn json_columns_mark_all(&mut self) {
        let ids: Vec<TabId> = self.tabs.iter().map(|t| t.id).collect();
        for id in ids {
            self.json_columns_mark(id);
        }
    }
}
