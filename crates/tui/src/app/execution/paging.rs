//! Pages of a result: fetching the next one, read failures and idle portals.

use crate::app::*;

impl App {
    /// Ask tab `id`'s session for the next page of its result.
    pub(in crate::app) fn fetch_page(&mut self, id: TabId) {
        let now = self.now();
        let Some(t) = self.tabs.get_mut(id) else { return };
        let qid = t.exec.query_id;
        t.exec.running = Some(Running {
            id: qid,
            started: now,
            fetch: true,
            count: false,
            estimate: false,
            cancelling: None,
            stopping: false,
            refused: false,
            export: false,
            apply: false,
            peek: false,
        });
        self.send_tab(id, DbCommand::FetchMore { id: qid });
    }

    /// The function the last statement of tab `id`'s run calls that may change rows, when its
    /// result would be held open with that not committed: one the server keeps open while the user
    /// reads (not one whose statement is read to its end at once), outside the user's block. A
    /// built-in never counts, nor does a function known only to read
    /// ([`KeyCatalog::only_reads`](datarig_core::driver::KeyCatalog::only_reads), read with the
    /// keys: nothing is asked here).
    pub(in crate::app) fn may_write_held(&self, id: TabId) -> Option<String> {
        let t = self.tabs.get(id)?;
        if t.exec.in_block || t.exec.session.as_ref()?.caps.reads_held_to_end {
            return None;
        }
        let risk = t.exec.prepared.clone().classify(&t.exec.run.statements.last()?.sql);
        if risk.writes || risk.explain != datarig_core::sql::risk::Explain::No {
            return None;
        }
        let keys = self.tab_keys(t).catalog();
        let unsure = |name: &Vec<String>| !keys.is_some_and(|k| k.only_reads(name));
        match risk.unchecked_calls.as_slice() {
            [] => risk.unchecked_call,
            calls => calls.iter().find(|n| unsure(n)).map(|n| n.join(".")),
        }
    }

    /// Rows of the active tab's result could not be read from its spill file (the grid shows
    /// them as not read): said in the status bar, the detail in the error log.
    pub(crate) fn results_read_failed(&mut self, fault: &datarig_core::fault::Fault) {
        // Every frame fails the same way until the rows change: said and logged once.
        if self.status.as_ref().is_some_and(|n| matches!(n.msg, Msg::ResultsReadFailed { .. })) {
            return;
        }
        let error = self.fault_text("results.read_failed", fault);
        self.status = Some(Notice::new(Msg::ResultsReadFailed { error }, Level::Error));
    }

    /// A movement key at the last row of a page that has another after it: say which key
    /// shows it (nothing is fetched by scrolling).
    pub(in crate::app) fn paging_hint(&mut self) {
        let t = self.tab();
        let Results::Rows(rs) = &t.results else { return };
        let len = rs.rows.len();
        // The last page ends with the rows read (and the new rows after them).
        if !t.grid.at_page_end(len) || (t.grid.window(len).end >= len && !rs.more) {
            return;
        }
        // `n` is the search's while one is on: the next page's key there.
        let key = self.next_page_key(self.grid_ctx());
        self.flash(Notice::new(Msg::ResultsPageHint { key }, Level::Info));
    }

    /// Tab `id`'s result has had its portal open for the policy's `paging_idle_timeout`
    /// without a fetch: ask the driver to close it (it ends the implicit transaction that held
    /// it, never the user's own). The rows stay, and the server may have more (unknown is not
    /// absent): the next page runs the statement again when it is on the allowlist.
    pub(in crate::app) fn close_idle_portal(&mut self, id: TabId) {
        let Some(t) = self.tabs.get_mut(id) else { return };
        let Some((rs, _)) = t.answer_rows_mut() else { return };
        let count = rs.rows.len() as u64;
        t.exec.paging = Paging::ClosedIdle;
        t.exec.uncommitted = None;
        let rerun = t.exec.prepared.repeatable(t.answer_sql()).is_ok();
        t.exec.rerun_ok = rerun;
        let qid = t.exec.query_id;
        self.send_tab(id, DbCommand::ClosePortal { id: qid });
        let m = if rerun {
            // `n` is the search's in a tab whose search is on (shown or not), and typed while its
            // prompt is open.
            let on = self.tabs.get(id).is_some_and(|t| t.find.prompting() || crate::app::grid_search::search_on(t));
            let key = self.next_page_key(if on { Ctx::GridMatches } else { Ctx::Grid });
            Msg::ResultsPagingClosedRerun { count, key }
        } else {
            Msg::ResultsPagingClosed { count }
        };
        self.tab_status(id, Notice::new(m, Level::Info));
    }
}
