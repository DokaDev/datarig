//! Action dispatch: what every [`Action`] does, which actions are available where, and
//! persisting settings the actions change.

use super::*;

impl App {
    /// Why `a` cannot run now (its availability says no), when that can be said: what its key
    /// says, and for a menu the few words shown next to it, dimmed.
    pub(super) fn unavailable_why(&self, a: Action) -> Option<menu::Off> {
        use menu::Off;
        let tab = !self.tabs.is_empty();
        // A table tab has neither a text to save nor a connection to switch.
        let table = tab && self.tab().is_table();
        // A DDL tab is read-only and stays where it was opened.
        let ddl = tab && self.tab().is_ddl();
        let info = |l: Label| Notice::new(l, Level::Info);
        Some(match a {
            Action::ScriptSave | Action::ScriptSaveAs if table => {
                Off::new(Label::MenuOffTableTab, info(Label::TableTabNoSave))
            }
            Action::SetTabConnection | Action::SetTabContext if table => {
                Off::new(Label::MenuOffTableTab, info(Label::TableTabNoRebind))
            }
            Action::ScriptSave | Action::ScriptSaveAs | Action::FormatSql | Action::ToggleComment if ddl => {
                Off::new(Label::MenuOffReadOnly, self.ddl_read_only_notice())
            }
            Action::SetTabConnection | Action::SetTabContext if ddl => {
                Off::new(Label::MenuOffDdlTab, info(Label::DdlNoRebind))
            }
            // No profile to pick yet: the key that adds one.
            Action::QuickConnect | Action::SetTabConnection if self.profiles.is_empty() => {
                let key = self.key_for(Action::NewProfile, Ctx::Nav);
                Off::said(Notice::new(Msg::BannerNoProfiles { key }, Level::Info))
            }
            // A query's rows are sorted in its text, not by its grid's headers.
            Action::Table(super::table_filter::TableAction::SortCycle | super::table_filter::TableAction::SortAdd)
                if !table =>
            {
                Off::new(Label::MenuOffOnlyTableTabs, info(Label::TableSortOnlyTableTabs))
            }
            // Only a table tab is duplicated.
            Action::DuplicateTab if tab && !table => {
                Off::new(Label::MenuOffOnlyTableTabs, info(Label::TabDuplicateOnlyTableTabs))
            }
            // Invisible columns the engine has not, that are not known yet, or none: said.
            // Left out of a menu where it is not offered.
            Action::Table(super::table_filter::TableAction::Invisible) if !table => {
                Off::said(info(Label::TableFilterOnlyTableTabs))
            }
            Action::Table(super::table_filter::TableAction::Invisible) => {
                Off::said(self.invisible_refusal(self.tab().id)?)
            }
            // A query's rows are filtered in its text, not by the filter dialog.
            Action::Table(_) if !table => Off::new(Label::MenuOffOnlyTableTabs, info(Label::TableFilterOnlyTableTabs)),
            // Another result than a text plan is shown, or none.
            Action::ExplainAsPlan
                if !self.tabs.is_empty() && self.tab().is_query() && self.tab_explains(self.tab().id) =>
            {
                self.explain_as_plan_off()
            }
            // A view that weighs the nodes of a plan of steps only (SQLite's): said.
            Action::Plan(super::plan::PlanAction::View(v))
                if tab && self.tab().exec.plan.as_ref().is_some_and(|p| !v.shows(&p.plan)) =>
            {
                Off::new(Label::MenuOffPlanStepsOnly, info(Label::PlanStepsOnlyView))
            }
            // A plan with `ANALYZE` the format refuses, for whatever reason (SQLite measures
            // nothing, MariaDB's is not built): said, never asked.
            Action::Explain(true) if tab && self.tab().is_query() => {
                let why = self.tab_explain(self.tab().id).and_then(|f| f.analyse_refused())?;
                Off::said(Notice::new(super::engine_why::why_text(&why), Level::Warning))
            }
            // An editor whose tab has no connection: said in its menu.
            Action::Relations(super::relations::RelationsAction::AtCursor)
                if tab
                    && self.focus == Focus::Editor
                    && (self.tab().is_query() || ddl)
                    && self.tab().profile.is_none() =>
            {
                Off::new(Label::MenuOffNotConnected, Notice::new(Label::RelationsNoConnection, Level::Warning))
            }
            _ => return None,
        })
    }

    /// Run a named action. Every key binding and every command-line entry ends up here.
    pub fn dispatch(&mut self, a: Action) {
        // While the launch-time move waits (the busy notice), nothing runs (there may be no
        // tab yet): Ctrl+C abandons the move and quits, as `q` does there.
        if a == Action::CancelQuery && self.overlays.top().is_some_and(|o| o.kind() == OverlayKind::Busy) {
            return self.request_quit();
        }
        // In the explorer's export's progress view `Ctrl+C` stops the export (asked first).
        if a == Action::CancelQuery && (self.tables_cancel_key() || self.import_cancel_key()) {
            return;
        }
        if !(action::spec(a).when)(self) {
            match a {
                // No transaction, something runs, or it failed: said why.
                Action::TxCommit | Action::TxRollback if !self.tabs.is_empty() => self.end_tx(a == Action::TxCommit),
                Action::TxSummary if !self.tabs.is_empty() => self.tx_summary(),
                Action::SessionView => self.session_view_without_profile(),
                // Said, as a key that does nothing would leave the user guessing.
                _ => {
                    if let Some(off) = self.unavailable_why(a) {
                        self.flash(off.notice);
                    }
                }
            }
            return;
        }
        // The filter dialog's operator picker is its top layer: of the dialog's own keys only
        // `Enter` (picks) and `Esc` (closes it) act; none reaches the dialog under it.
        if self.filter_dialog_picker_on_top()
            && matches!(a, Action::FilterDialog(_) | Action::Table(table_filter::TableAction::History))
            && !matches!(
                a,
                Action::FilterDialog(filter_dialog::DialogAction::Apply | filter_dialog::DialogAction::Cancel)
            )
        {
            return;
        }
        // A popup of the filter dialog has no history of filters: that list is the whole
        // dialog's.
        if matches!(a, Action::Table(table_filter::TableAction::History))
            && self.overlays.top().is_some_and(|o| o.kind() == OverlayKind::FilterDialog)
            && self.filter_dialog().is_some_and(filter_dialog::FilterDialog::is_popup)
        {
            return;
        }
        // A peek below the grid's row has the keys: the grid's go to its rows, none changes one.
        if self.peek_focused() && self.peek_action(a) {
            return;
        }
        match a {
            // A DDL tab has nothing to run: the run key reads its DDL again.
            Action::RunStatement if self.tab().is_ddl() => self.load_ddl(self.tab().id),
            // A table tab runs its query (its filter and order).
            Action::RunStatement if self.tab().is_table() => self.table_rerun(self.tab().id),
            Action::Table(t) => self.table_action(t),
            Action::FilterDialog(a) => self.filter_dialog_action(a),
            Action::RunStatement => {
                if !self.layout.too_small {
                    let t = self.tab_mut();
                    t.popup = None;
                    t.completion_due = None;
                    self.execute_current();
                }
            }
            Action::CancelQuery => self.cancel(),
            Action::Monitor(m) => self.monitor_action(m),
            Action::TxCommit => self.end_tx(true),
            Action::TxRollback => self.end_tx(false),
            Action::TxSummary => self.tx_summary(),
            Action::OpenCommands => self.toggle_commands(),
            Action::ShowCompletions => {
                if self.filter_dialog_sql_field().is_some() {
                    self.tab_mut().completion_due = None;
                    self.filter_dialog_complete(true, None);
                } else if self.focus == Focus::Editor && self.tab().editor.mode == Mode::Insert {
                    self.tab_mut().completion_due = None;
                    self.update_completion(true);
                }
            }
            Action::ExternalEdit => self.request_external_edit(),
            Action::OpenMenu => self.open_action_menu(),
            Action::TabMenu => self.open_tab_menu_here(),
            Action::Suspend => self.request_suspend(),
            Action::FormatSql => self.format_sql(),
            Action::ToggleComment => self.toggle_comment(),
            // In the "Tunnels" section: a new preset; in the "Environments" section: a new
            // environment.
            Action::NewProfile if self.focus == Focus::Tree && self.in_tunnels_section() => {
                self.open_tunnel_form(None, false)
            }
            Action::NewProfile if self.focus == Focus::Tree && self.in_environments_section() => {
                self.open_environment_form(None, false)
            }
            Action::NewProfile if self.focus == Focus::Tree && self.in_sessions_section() => {
                self.open_session_form(None, false)
            }
            Action::NewSession => self.open_session_form(None, false),
            Action::NewEnvironment => self.open_environment_form(None, false),
            Action::NewProfile => self.open_form(None, false),
            Action::NewTunnel => self.open_tunnel_form(None, false),
            Action::SaveAsTunnel => self.open_save_as_tunnel(),
            Action::SessionView => self.session_view(),
            Action::FormSessionView => self.form_session_view(),
            Action::TestConnection
                if self.focus == Focus::Tree
                    && !self.overlays.is_open(OverlayKind::ProfileForm)
                    && self.selected_session().is_some() =>
            {
                if let Some(id) = self.selected_session() {
                    self.test_session(id)
                }
            }
            Action::TestConnection => match self.selected_tunnel().filter(|_| self.focus == Focus::Tree) {
                Some(id) if !self.overlays.is_open(OverlayKind::ProfileForm) => self.test_tunnel(id),
                _ => {
                    let p = self.action_profile();
                    self.test_in_context(p)
                }
            },
            Action::TestCurrent => {
                let p = self.tab().profile;
                self.test_in_context(p)
            }
            Action::QuickConnect => self.open_quick(QuickPurpose::Open),
            Action::EditProfile | Action::DuplicateProfile if self.selected_tunnel().is_some() => {
                self.open_tunnel_form(self.selected_tunnel(), a == Action::DuplicateProfile)
            }
            Action::EditProfile | Action::DuplicateProfile if self.selected_session().is_some() => {
                self.open_session_form(self.selected_session(), a == Action::DuplicateProfile)
            }
            Action::EditProfile if self.default_rules_selected() => self.open_default_rules_form(),
            Action::DuplicateProfile if self.default_rules_selected() => self.default_rules_fixed(),
            Action::EditProfile | Action::DuplicateProfile if self.selected_environment().is_some() => {
                self.open_environment_form(self.selected_environment(), a == Action::DuplicateProfile)
            }
            Action::EditProfile | Action::DuplicateProfile => {
                let i = self.selected_profile().and_then(|id| self.profiles.iter().position(|p| p.id == id));
                if i.is_some() {
                    self.open_form(i, a == Action::DuplicateProfile);
                }
            }
            Action::EditCurrent => {
                let i = self.tab().profile.and_then(|id| self.profiles.iter().position(|p| p.id == id));
                if i.is_some() {
                    self.open_form(i, false);
                }
            }
            Action::Disconnect => {
                if let Some(id) = self.selected_profile() {
                    self.request_disconnect(id, false);
                }
            }
            Action::DisconnectCurrent | Action::ReconnectCurrent => {
                if let Some(id) = self.tab().profile {
                    self.request_disconnect(id, a == Action::ReconnectCurrent);
                }
            }
            Action::OpenConsole => {
                if let Some(id) = self.selected_profile() {
                    self.open_console(id, true);
                    if matches!(self.conns.state(id), NodeState::Disconnected | NodeState::Failed) {
                        self.connect(id);
                    }
                }
            }
            Action::SetTabConnection => self.request_set_connection(),
            Action::SetTabContext => self.request_set_context(None),
            Action::SetLanguage(s) => self.set_language(s),
            Action::FocusNext => {
                self.tab_mut().popup = None;
                self.cycle_focus(1);
            }
            Action::FocusPrev => {
                self.tab_mut().popup = None;
                self.cycle_focus(-1);
            }
            Action::Quit => self.request_quit(),
            Action::SetIcons(i) => self.set_icons(i),
            Action::SetDefaultSource(d) => self.set_default_source(d),
            Action::ToggleIcons => self.set_icons(if self.icons_on() { IconsSetting::Off } else { IconsSetting::On }),
            Action::Help => self.open_help(false),
            Action::DismissOnboarding => self.dismiss_onboarding(),
            Action::HelpAll => self.open_help(true),
            Action::WhatsNew => self.open_whats_new(),
            Action::ListUnread => self.open_unread(None),
            Action::StatusMessage => self.open_status_message(),
            Action::UpdateStatus => self.show_update_status(),
            // A selected range goes first, then the grid.
            // The inspector goes back to its grid; the grid drops a selected range first, then
            // goes back to the editor.
            Action::PaneBack if self.focus == Focus::Inspector => self.focus = Focus::Results,
            Action::PaneBack => {
                if self.tab_mut().grid.anchor.take().is_some() {
                    self.selecting_done();
                } else {
                    // Back to the editor (a zoom of the results ends); a table tab has none.
                    self.focus = if self.editor_shown() { Focus::Editor } else { Focus::Tree };
                }
            }
            Action::Zoom => self.toggle_zoom(),
            Action::ToggleExplorer => self.toggle_explorer(),
            Action::ExplorerWidth(wider) => self.step_explorer(wider),
            Action::Copy(scope, f) => self.copy_scoped(scope, f),
            Action::NewTab => self.new_tab(),
            Action::CloseTab => self.request_close_tab(),
            Action::ReopenTab => self.reopen_tab(),
            Action::DuplicateTab => self.duplicate_tab(),
            Action::TabList => self.open_tab_list(),
            Action::NextTab => self.switch_tab(|t| {
                t.cycle(1);
                true
            }),
            Action::PrevTab => self.switch_tab(|t| {
                t.cycle(-1);
                true
            }),
            Action::GotoTab(n) => self.switch_tab(|t| t.activate(usize::from(n) - 1)),
            Action::MoveTab(right) => self.move_active_tab(right),
            Action::GrabTab => self.grab_tab(),
            Action::ScriptSave => self.save_current(),
            Action::ScriptSaveAs => {
                let id = self.tab().id;
                self.ask_script_name(id, false);
            }
            Action::ScriptRename => {
                if let Some(p) = self.current_script() {
                    self.open_rename_script(p, false);
                }
            }
            Action::ScriptSaveConnection => self.save_script_connection(),
            Action::ScriptOpen => self.open_script_chooser(),
            Action::FileOpen => self.open_file_pick(super::key_picker::SqlPick::Open),
            Action::FileSaveAs => {
                let tab = self.tab().id;
                self.open_file_pick(super::key_picker::SqlPick::SaveAs(tab));
            }
            Action::PickKeyFile => self.pick_form_file(),
            Action::PickExportPath => self.open_export_path_pick(),
            Action::PickImportFile => self.open_import_file_pick(),
            Action::ScriptDelete => {
                if let Some(p) = self.current_script() {
                    self.request_delete_script(p);
                }
            }
            Action::OpenSettings => self.open_settings(),
            Action::ToggleDetail => self.detail.visible = !self.detail.visible,
            Action::DetailTab => self.detail.tab = self.detail.tab.other(),
            Action::DetailStep(next) => self.detail_step(next),
            Action::Explorer(e) => self.explorer_action(e),
            Action::Grid(g) => self.grid_action(g),
            Action::Panel(p) => self.panel_action(p),
            Action::PageNext => self.page_next(),
            Action::PagePrev => self.page_prev(),
            Action::CountRows => self.count_rows(),
            Action::Export => self.export_action(),
            Action::ReloadDdl => self.load_ddl(self.tab().id),
            Action::DdlToConsole => self.ddl_to_console(),
            Action::CopyDdl => self.copy_ddl(),
            Action::ResultTab(next) => self.cycle_result_tab(if next { 1 } else { -1 }),
            Action::Explain(analyze) => self.explain(analyze),
            Action::ExplainAsPlan => self.explain_as_plan(),
            Action::Plan(p) => self.plan_action(p),
            Action::Chart(c) => self.chart_action(c),
            Action::Relations(r) => self.relations_action(r),
            Action::GridSearch(s) => self.grid_search_action(s),
            Action::Edit(e) => self.edit_action(e),
            Action::Changes(c) => self.changes_action(c),
        }
    }

    /// `j` / `k` in the inspector: the next or previous column of the row in the order shown, a
    /// hidden one too (then the grid's cell stays where it is).
    fn detail_step(&mut self, next: bool) {
        let t = self.tabs.active_mut();
        let Results::Rows(rs) = &t.results else { return };
        let n = rs.columns.len();
        if n == 0 {
            return;
        }
        let at = t.grid.order().place(t.grid.inspected());
        let to = if next { (at + 1).min(n - 1) } else { at.saturating_sub(1) };
        t.grid.inspect_col(t.grid.order().at(to), n);
    }

    pub(super) fn grid_action(&mut self, g: GridAction) {
        // The Messages of the run, or an error in place of its rows: the movement keys scroll the lines.
        let t = self.tabs.active_mut();
        let lines = match (t.exec.view, &t.results) {
            (super::tabs::ResultView::Messages, _) => Some(&mut t.exec.messages_scroll),
            (super::tabs::ResultView::Rows, Results::Error(_)) => Some(&mut t.exec.error_scroll),
            _ => None,
        };
        if let Some(s) = lines {
            match g {
                GridAction::Down => *s += 1,
                GridAction::Up => *s = s.saturating_sub(1),
                GridAction::PageDown | GridAction::HalfDown => *s += 10,
                GridAction::PageUp | GridAction::HalfUp => *s = s.saturating_sub(10),
                GridAction::Top => *s = 0,
                GridAction::Bottom => *s = usize::MAX / 2,
                _ => {}
            }
            return;
        }
        // The cursor's cell, the selection: none while the grid shows no cell (the keys that
        // copy say so as any copy does).
        // The inspector's column is any of the row's, a hidden one too.
        let inspector = g == GridAction::ViewCell && self.focus == Focus::Inspector;
        let cells = matches!(
            g,
            GridAction::ViewCell
                | GridAction::Select
                | GridAction::SelectRows
                | GridAction::SelectAll
                | GridAction::MoveCol(_)
        );
        if cells && !inspector && self.refused_without_cell() {
            return;
        }
        let t = self.tabs.active_mut();
        if let (GridAction::ViewCell, Results::Rows(rs)) = (g, &mut t.results) {
            t.grid.load_selected(rs);
        }
        let Results::Rows(rs) = &t.results else { return };
        let (total, ncols) = (rs.rows.len(), rs.columns.len());
        let grid = &mut t.grid;
        let page = grid.page_rows.max(1) as isize;
        // A key brings the view back to the selection a wheel scroll left.
        grid.detached = false;
        match g {
            GridAction::Down => grid.move_row(1, total),
            GridAction::Up => grid.move_row(-1, total),
            GridAction::Left => grid.move_col(-1, ncols),
            GridAction::Right => grid.move_col(1, ncols),
            GridAction::PageDown => grid.move_row(page, total),
            GridAction::PageUp => grid.move_row(-page, total),
            GridAction::HalfDown => grid.move_row(page / 2, total),
            GridAction::HalfUp => grid.move_row(-page / 2, total),
            // The first and last row of the page.
            GridAction::Top => grid.row = grid.window(total).start,
            GridAction::Bottom => grid.row = grid.window(total).end.saturating_sub(1),
            // The first and last shown column (a hidden one is stepped over).
            GridAction::FirstCol => grid.go_to(grid.row, grid.first_shown(ncols).unwrap_or(0)),
            GridAction::LastCol => grid.go_to(grid.row, grid.last_shown(ncols).unwrap_or(ncols.saturating_sub(1))),
            GridAction::ViewCell => {
                let col = if inspector { grid.inspected() } else { grid.col };
                if let Some((column, text)) = viewer_text_of(rs, grid.row, col, &self.i18n) {
                    self.overlays.push(Overlay::CellViewer(Viewer { column, text, scroll: 0, view_h: 1 }));
                }
            }
            GridAction::CopyCell => return self.copy_keys(copy::CopyWhat::Cell),
            GridAction::CopyRow => return self.copy_keys(copy::CopyWhat::Row),
            GridAction::CopyDefault => return self.open_copy_default(),
            GridAction::Select => return self.toggle_selection(false),
            GridAction::SelectRows => return self.toggle_selection(true),
            GridAction::SelectAll => return self.select_all(),
            GridAction::MoveCol(to) => return self.move_columns(to),
            GridAction::ResetCols => return self.reset_columns(),
        }
        // Pages are explicit: at the end of one, say which key shows the next.
        if matches!(g, GridAction::Down | GridAction::PageDown | GridAction::HalfDown | GridAction::Bottom) {
            self.paging_hint();
        }
    }

    /// Every quit goes through here. With a form whose changes are not saved, a query running,
    /// a transaction open or a tab whose text could not be saved, ask first and say what would
    /// be lost; otherwise quit at once.
    pub(super) fn request_quit(&mut self) {
        // Changes pending in a result are lost too: asked about first.
        if self.quitting.is_none() && !self.form_edited() && self.ask_leave(super::edit::Leave::Quit) {
            return;
        }
        if self.quitting.is_none() && self.form_edited() {
            // A question already up (or a password asked) is answered first: replacing it would
            // drop what its answer does.
            let asked = self.overlays.asked(OverlayKind::Confirm)
                || self.overlays.asked(OverlayKind::RunConfirm)
                || self.overlays.tx_summary().is_some()
                || self.overlays.prompt().is_some_and(|p| !matches!(p.purpose, PromptPurpose::Test(_)));
            if asked {
                return self.flash(Notice::new(Label::QuitAnswerFirst, Level::Info));
            }
            // Asked while a test runs, a question the test raises (a host key to trust) would
            // take the place of this one: the test stops first, as the form's `Esc` stops it.
            self.cancel_test();
            // What would cover the question goes: the session view, the test's password prompt.
            self.overlays.close(OverlayKind::SessionView);
            if self.overlays.prompt().is_some() {
                self.prompt_closed();
                // Another prompt waited behind it (a tunnel's secret): it is answered first.
                if self.overlays.prompt().is_some() {
                    return;
                }
            }
            return self.confirm(
                Label::FormDiscardTitle,
                Label::FormDiscardText,
                Label::FormDiscardKeys,
                ConfirmAction::DiscardFormQuit,
            );
        }
        // Everything is written first; a saved query that changed on disk is not, and asks.
        self.save_workspace();
        if self.overlays.confirm().is_some_and(|c| matches!(c.action, ConfirmAction::ScriptConflict(_))) {
            return;
        }
        // An export writing a file counts as work that runs.
        let running =
            self.tabs.iter().any(|t| t.exec.running.is_some() || self.exporting(t.id)) || self.tables_exporting();
        let queued = self.tabs.iter().any(|t| self.is_queued(t.id));
        let texts = [Label::QuitRunning, Label::QuitTx, Label::QuitRunningTx, Label::QuitQueued];
        let conflicts = self.conflicted(None) > 0;
        // The final flush above failed for these (a failed write, a full disk, …).
        let unsaved = self.unsaved(None) > 0;
        let text = tab_ops::at_risk(running, queued, self.any_tx_at_risk(), texts)
            .or(conflicts.then_some(Label::QuitScriptConflict))
            .or(unsaved.then_some(Label::QuitUnsaved));
        let import = self.import_at_risk(None);
        let text = text.or(import.is_some().then_some(Label::QuitImport));
        let Some(text) = text else {
            self.finish_quit();
            return;
        };
        if self.quitting.is_some() {
            return;
        }
        self.make_way_for_question();
        let mut details: Vec<Msg> = if unsaved { self.unsaved_error(None).into_iter().collect() } else { Vec::new() };
        // A second instance keeps no copy of the text not saved to files: why they would be lost.
        if unsaved && self.files_unkept() > 0 {
            details.push(Msg::Label(Label::FilesSecondInstance));
        }
        details.extend(import);
        self.overlays.push(Overlay::Confirm(Confirm {
            title: Label::QuitTitle,
            text: text.into(),
            details,
            keys: Label::QuitKeys,
            action: ConfirmAction::Quit,
            folder: None,
            path: None,
            tx: None,
            statement: None,
            buttons: Default::default(),
        }));
        // An open transaction is all there is to lose: commit or roll back first.
        if !self.offer_commit_way() && text == Label::QuitTx {
            self.offer_tx_choices();
        }
    }

    /// The open form, or one waiting under it for it to close, has changes that are not saved.
    /// A form being saved is not asked about: the quit goes on as it did before, and a save that
    /// waits for the keychain is left unfinished.
    fn form_edited(&self) -> bool {
        let Some(open) = self.overlays.form().filter(|f| !f.saving) else { return false };
        std::iter::successors(Some(open), |f| f.back_to.as_deref()).any(|f| f.edited())
    }

    /// `y` to quitting with a form's changes not saved: the form (and any waiting under it)
    /// goes without saving, then the quit goes on and asks what else would be lost.
    fn discard_forms_and_quit(&mut self) {
        while self.overlays.take_form().is_some() {}
        // Lists the form opened go with it.
        self.overlays.close(OverlayKind::Picker);
        self.overlays.close(OverlayKind::Chooser);
        self.overlays.close(OverlayKind::NameInput);
        self.clear_test();
        self.request_quit();
    }

    /// Keys of a yes/no confirmation.
    /// A switch or a replace was not confirmed: nothing of it stays pending.
    fn confirm_kept(&mut self) {
        self.overlays.close(OverlayKind::Confirm);
        self.pending_context = None;
        if let Some(t) = self.overlays.script_tree_mut() {
            t.overwrite = None;
        }
    }

    pub(super) fn confirm_key(&mut self, key: KeyEvent, repeat: bool) {
        // A question that shows a statement scrolls (held keys too).
        if let Some(s) = self.overlays.confirm_mut().and_then(|c| c.statement.as_mut())
            && s.body.scroll_key(key.code)
        {
            return;
        }
        let Some((action, folder, path)) =
            self.overlays.confirm().map(|c| (c.action, c.folder.clone(), c.path.clone()))
        else {
            return;
        };
        if let ConfirmAction::ScriptConflict(id) = action {
            if !repeat {
                self.conflict_key(id, key);
            }
            return;
        }
        if let ConfirmAction::CloseFile(id) = action {
            if !repeat {
                self.close_file_key(id, key);
            }
            return;
        }
        if action == ConfirmAction::KeychainOffer {
            if !repeat {
                self.keychain_offer_key(key.code);
            }
            return;
        }
        // `Enter` keeps whatever the answer would lose (Cancel is the default): only `y` quits,
        // deletes, disconnects, closes, switches or replaces.
        // `Enter` says yes only to a copy, which loses nothing.
        let enter_yes = matches!(action, ConfirmAction::Copy | ConfirmAction::FetchThenCopy);
        let code = if key.code == KeyCode::Enter && !enter_yes { KeyCode::Char('n') } else { key.code };
        // Kept switches and replaces leave nothing pending.
        let keeps = matches!(
            action,
            ConfirmAction::SetConnection(_)
                | ConfirmAction::SetContext(_)
                | ConfirmAction::OverwriteScript
                | ConfirmAction::CloseTab(_)
        );
        match code {
            // While a commit that can be stopped is on its way, going on would not say how it ends.
            KeyCode::Char('y') if self.overlays.confirm().is_some_and(|q| q.tx.as_ref().is_some_and(|t| t.stop)) => {}
            KeyCode::Char('y') | KeyCode::Enter if !repeat => {
                self.overlays.close(OverlayKind::Confirm);
                self.confirmed(action, folder, path);
            }
            // Roll back, or commit, the open transactions the answer ends first.
            KeyCode::Char(c @ ('r' | 'c'))
                if !repeat
                    && self.overlays.confirm().is_some_and(|q| {
                        q.tx.as_ref().is_some_and(|t| match c {
                            'r' => t.ways.is_empty() || t.stop,
                            _ => t.commit,
                        })
                    }) =>
            {
                self.tx_choice(c == 'c')
            }
            KeyCode::Char('n') | KeyCode::Esc if keeps => self.confirm_kept(),
            KeyCode::Char('n') | KeyCode::Esc => {
                self.overlays.close(OverlayKind::Confirm);
                if action == ConfirmAction::TrustHostKey {
                    self.host_key_answered(false);
                }
                if action == ConfirmAction::ChangeSource {
                    self.source_change_answered(false);
                }
                if action == ConfirmAction::PasswordChoice {
                    self.password_chosen(false);
                }
                if action == ConfirmAction::Copy {
                    self.pending_copy = None;
                }
                if action == ConfirmAction::FetchThenCopy {
                    self.pending_fetch_copy = None;
                }
                if action == ConfirmAction::ExplainAgain {
                    self.as_plan_declined();
                }
                // The run asked about does not run: what it took stays in the editor.
                if let ConfirmAction::LeaveEdits(super::edit::Leave::Run(id)) = action {
                    self.pending_leave = None;
                    self.unstage_run(id);
                }
                if matches!(action, ConfirmAction::ExportStart | ConfirmAction::ExportReplace) {
                    self.export_answered(false, action == ConfirmAction::ExportReplace);
                }
                if action == ConfirmAction::TablesReplace {
                    self.tables_replace_answered(false);
                }
                if action == ConfirmAction::TablesStart {
                    self.tables_start_answered(false);
                }
                if let ConfirmAction::MonitorAction { tab, .. } = action {
                    self.monitor_declined(tab);
                }
                if let ConfirmAction::FilterCalls(tab) = action {
                    self.filter_calls_declined(tab);
                }
                if let ConfirmAction::TableReadLocks(tab) = action {
                    self.table_locks_declined(tab);
                }
            }
            _ => {}
        }
    }

    /// What a yes to the question of `action` does (`folder`, `path`: what it is about).
    pub(super) fn confirmed(
        &mut self,
        action: ConfirmAction,
        folder: Option<datarig_core::profile::folder::FolderPath>,
        path: Option<String>,
    ) {
        match action {
            ConfirmAction::Quit => self.quit_anyway(),
            ConfirmAction::ChangeSource => self.source_change_answered(true),
            ConfirmAction::CloseTab(id) => self.close_tab(id),
            ConfirmAction::ReplaceFile(tab) => {
                if let Some(p) = path {
                    self.save_file_as(tab, std::path::PathBuf::from(p), true);
                }
            }
            ConfirmAction::ReloadFile(tab) => self.reload_doc(tab),
            ConfirmAction::Disconnect { id, reconnect } => self.disconnect(id, reconnect),
            ConfirmAction::DeleteProfile(id) => self.delete_profile(id),
            ConfirmAction::DeleteFolder => {
                if let Some(f) = folder {
                    self.delete_folder(f);
                }
            }
            ConfirmAction::SetConnection(tab) => self.open_quick(QuickPurpose::Bind { tab, run: None }),
            ConfirmAction::SetContext(tab) => match self.pending_context.take() {
                Some((t, ctx)) if t == tab => self.set_context(tab, ctx),
                _ => self.open_context_picker(tab),
            },
            ConfirmAction::DeleteScript => {
                if let Some(p) = path {
                    self.delete_script(&p);
                }
            }
            ConfirmAction::DeleteScriptFolder => {
                if let Some(p) = path {
                    self.delete_script_folder(&p);
                }
            }
            ConfirmAction::Copy => self.copy_confirmed(),
            ConfirmAction::FetchThenCopy => self.fetch_then_copy(),
            ConfirmAction::OverwriteScript => self.overwrite_confirmed(),
            ConfirmAction::TrustHostKey => self.host_key_answered(true),
            ConfirmAction::DeleteTunnel(id) => self.delete_tunnel(id),
            ConfirmAction::DeleteEnvironment(id) => self.delete_environment(id),
            ConfirmAction::AdoptEnvironment => self.adopt_environment_confirmed(),
            ConfirmAction::AdoptPresets => {
                self.env_adopt_confirmed = true;
                self.add_environment_presets();
                self.env_adopt_confirmed = false;
            }
            ConfirmAction::DeleteSession(id) => self.delete_session(id),
            ConfirmAction::ExplainAgain => self.explain_as_plan_confirmed(),
            ConfirmAction::KeychainSecurityTool => self.keychain_access_changed(KeychainAccess::SecurityTool),
            ConfirmAction::PasswordChoice => self.password_chosen(true),
            ConfirmAction::ExportStart => self.export_answered(true, false),
            ConfirmAction::ExportReplace => self.export_answered(true, true),
            ConfirmAction::TablesReplace => self.tables_replace_answered(true),
            ConfirmAction::TablesStart => self.tables_start_answered(true),
            ConfirmAction::CloseDraining { tab, query } => self.close_draining_confirmed(tab, query),
            ConfirmAction::CancelWrite { tab, query, statement } => self.cancel_write_confirmed(tab, query, statement),
            ConfirmAction::ImportStop => self.import_stop_confirmed(),
            ConfirmAction::ImportLeave => self.import_leave_confirmed(),
            ConfirmAction::TablesStop => {
                self.stop_tables_export();
            }
            ConfirmAction::TakeFile(id) => self.take_confirmed(id),
            ConfirmAction::DiscardForm => self.cancel_form(),
            ConfirmAction::DiscardFormQuit => self.discard_forms_and_quit(),
            ConfirmAction::DiscardEdits { tab, result } => self.edit_discard(tab, result),
            ConfirmAction::LeaveEdits(leave) => self.leave_confirmed(leave),
            ConfirmAction::MonitorAction { tab, .. } => self.monitor_confirmed(tab),
            ConfirmAction::FilterCalls(tab) => self.filter_calls_confirmed(tab),
            ConfirmAction::TableReadLocks(tab) => self.table_locks_confirmed(tab),
            ConfirmAction::FilterHistoryClear { all } => self.filter_history_clear_confirmed(all),
            ConfirmAction::ScriptConflict(_) | ConfirmAction::CloseFile(_) | ConfirmAction::KeychainOffer => {}
        }
    }

    /// "Quit anyway": cancel the running query, then close the session — the server rolls back
    /// an open transaction when its connection closes — and quit. A query that does not stop
    /// within [`QUIT_GRACE`] is left to the server (the connection closes regardless).
    fn quit_anyway(&mut self) {
        self.cancel_all();
        // One whose rows are being committed is waited for as a statement is.
        self.stop_import();
        if self.any_running() {
            self.quitting = Some(Instant::now());
        } else {
            // Only statements waiting for a connection: dropped, nothing to wait for.
            self.finish_quit();
        }
    }

    /// The process was asked to end (SIGTERM, SIGHUP, …): what can be written is written (a
    /// saved query that changed on disk is left alone), the sessions close (the server stops
    /// what runs and rolls back open transactions) and the app quits without asking.
    pub fn quit_on_signal(&mut self) {
        self.waiting_commits = self.commits_on_files();
        self.finish_quit();
    }

    /// The query stopped (or the grace time is over): close the session and quit.
    pub(super) fn finish_quit(&mut self) {
        self.quitting = None;
        self.usage_at_quit();
        self.save_workspace();
        // The filter history held back by its debounce, written before the process goes.
        self.flush_filter_history();
        // So are the hidden columns.
        self.flush_table_view();
        // Exports end their files (a partial file that reads) before the process goes.
        self.end_exports_for_quit();
        self.parting = self.commits_left();
        self.close_sessions();
        let ids: Vec<ProfileId> = self.conns.iter().map(|(id, _)| id).collect();
        for id in ids {
            self.conns.next_generation(id);
        }
        for t in self.tabs.iter_mut() {
            t.exec.running = None;
            t.tx_reset();
        }
        self.quit = true;
    }

    /// `on` and `off` are saved at once; `auto` (not decided yet) asks the question again,
    /// whose answer is saved.
    pub(super) fn set_icons(&mut self, icons: IconsSetting) {
        let msg = match icons {
            IconsSetting::On => Label::IconsSwitchedOn,
            IconsSetting::Off => Label::IconsSwitchedOff,
            IconsSetting::Auto => return self.overlays.push(Overlay::IconsAsk(super::overlay::IconsAsk::default())),
        };
        self.icons = icons;
        let saved = self.persist();
        self.flash(saved.unwrap_or(Notice::new(msg, Level::Info)));
    }

    /// Keys of the icons question: `y` yes, `n` no, `Enter` what has the focus (No at first),
    /// `Tab`/arrows/`h`/`l` move the focus, `Esc` ask again later (nothing saved).
    /// Held keys do nothing.
    pub(super) fn icons_ask_key(&mut self, key: KeyEvent, repeat: bool) {
        let Some(q) = self.overlays.icons_ask_mut().filter(|_| !repeat) else { return };
        match key.code {
            KeyCode::Char('y') => self.icons_answered(true),
            KeyCode::Char('n') => self.icons_answered(false),
            // Not answered: the setting stays as it is (text marks while undecided), and the
            // next launch asks again.
            KeyCode::Esc => self.overlays.close(OverlayKind::IconsAsk),
            KeyCode::Enter => {
                let yes = q.yes_focused;
                self.icons_answered(yes);
            }
            KeyCode::Tab | KeyCode::BackTab => q.yes_focused = !q.yes_focused,
            KeyCode::Left | KeyCode::Char('h') => q.yes_focused = true,
            KeyCode::Right | KeyCode::Char('l') => q.yes_focused = false,
            _ => {}
        }
    }

    /// The icons question was answered: saved as `on` or `off`.
    fn icons_answered(&mut self, yes: bool) {
        self.overlays.close(OverlayKind::IconsAsk);
        self.set_icons(if yes { IconsSetting::On } else { IconsSetting::Off });
    }

    pub(super) fn set_language(&mut self, s: LangSetting) {
        self.lang_setting = s;
        self.i18n.set_lang(match s {
            LangSetting::En => Lang::En,
            LangSetting::Ko => Lang::Ko,
            LangSetting::Auto => self.auto_lang,
        });
        let m = self.persist();
        self.flash(m.unwrap_or(Notice::new(Label::LangSwitched, Level::Info)));
    }

    /// Save the settings, profiles, folders and `last_used` to the config file. Plaintext passwords that
    /// could not be moved to the keychain at launch are written back unchanged. Returns a
    /// message worth showing, if any.
    ///
    /// A change of a profile or a folder that is not saved is undone: left here it would stand in the
    /// way of later saves. Where the file can never be written ([`Fault::never_writable`]) it holds
    /// for this run, and nothing takes it back later: [`App::go_back`] undoes the last change only. A
    /// setting holds for this run too, unless somebody else changed the one that protects.
    pub(super) fn persist(&mut self) -> Option<Notice> {
        self.persist_or_why().unwrap_or_else(|error| Some(Notice::new(Msg::ConfigSaveFailed { error }, Level::Error)))
    }

    /// [`App::persist`], with why nothing was saved in the UI language, for a caller that says more.
    pub(super) fn persist_or_why(&mut self) -> Result<Option<Notice>, String> {
        self.try_persist().map_err(|f| {
            if f.is_config_conflict() {
                self.go_back();
            } else if !f.never_writable() {
                self.go_back_to_items();
            }
            self.keep();
            self.fault_text("config.save_failed", &f)
        })
    }

    /// Remember how things are after a save (or a try), for [`App::go_back`] of the next one.
    pub(super) fn keep(&mut self) {
        self.kept = Kept {
            profiles: self.profiles.clone(),
            folders: self.folders.clone(),
            presets: self.presets.clone(),
            policies: self.policies.clone(),
            session_presets: self.session_presets.clone(),
            default_source: self.default_source,
            prefs: self.prefs,
        };
    }

    /// Why a save was refused: `f`, or a change from before that is here and could not be saved
    /// ([`Fault::never_writable`]). That one stands in the way if a save is refused without the change
    /// it is for, too.
    pub(super) fn or_earlier(&mut self, f: datarig_core::fault::Fault) -> datarig_core::fault::Fault {
        use datarig_core::fault::{ConfigConflict, Fault, FaultKind};
        self.swap_kept();
        let earlier = self.check_config();
        let mut names = self.on_config(|base, settings, profiles| base.unsaved(settings, profiles));
        self.swap_kept();
        let Err(Fault { kind: FaultKind::ConfigConflict(c), detail }) = earlier else { return f };
        // None of those: what stands in the way itself.
        if let (true, ConfigConflict::Changed { name, .. }) = (names.is_empty(), *c) {
            names.push(name);
        }
        Fault { kind: FaultKind::ConfigConflict(Box::new(ConfigConflict::Earlier { names })), detail }
    }

    fn swap_kept(&mut self) {
        use std::mem::swap;
        swap(&mut self.profiles, &mut self.kept.profiles);
        swap(&mut self.folders, &mut self.kept.folders);
        swap(&mut self.presets, &mut self.kept.presets);
        swap(&mut self.policies, &mut self.kept.policies);
        swap(&mut self.session_presets, &mut self.kept.session_presets);
        swap(&mut self.default_source, &mut self.kept.default_source);
        swap(&mut self.prefs, &mut self.kept.prefs);
    }

    fn go_back(&mut self) {
        (self.default_source, self.prefs) = (self.kept.default_source, self.kept.prefs);
        self.secrets.stores().access.set(self.prefs.keychain_access);
        self.go_back_to_items();
    }

    fn go_back_to_items(&mut self) {
        let Kept { profiles, mut folders, .. } = self.kept.clone();
        // What was opened and closed since stays so.
        for f in folders.iter().cloned().collect::<Vec<_>>() {
            if folders.is_expanded(&f) != self.folders.is_expanded(&f) {
                folders.toggle(&f);
            }
        }
        (self.profiles, self.folders) = (profiles, folders);
        for id in self.profiles.iter().map(|p| p.id).collect::<Vec<_>>() {
            self.sync_profile_tabs(id);
        }
    }

    /// Whether a save would be refused as things and the file are now ([`config::Base::check`]).
    pub(super) fn check_config(&mut self) -> Result<(), datarig_core::fault::Fault> {
        match self.config_path.clone().filter(|_| !self.migrating) {
            Some(path) => self.on_config(|base, settings, profiles| base.check(&path, settings, profiles)),
            None => Ok(()),
        }
    }

    /// Whether the file has the connection or tunnel `id` as it is here ([`config::Base::shows`]).
    pub(super) fn config_shows(&mut self, id: &str) -> Result<(), datarig_core::fault::Fault> {
        match self.config_path.clone().filter(|_| !self.migrating) {
            Some(path) => self.on_config(|base, settings, profiles| base.shows(&path, id, settings, profiles)),
            None => Ok(()),
        }
    }

    /// Whether the password typed for the connection or tunnel `id` (called `name`) may be stored now
    /// that it opened: only while the file has it as this window shows it. Else another server would
    /// get it after a restart, or nobody would ever remove it. If not, it is kept for this run, and
    /// this says so.
    pub(super) fn may_store_secret(&mut self, id: &str, name: &str) -> Result<(), Notice> {
        self.config_shows(id).map_err(|f| {
            self.fault_text("secret.not_saved", &f);
            let notice = Notice::new(Msg::SecretNotSaved { name: name.to_string() }, Level::Warning);
            self.notices.push(notice.clone());
            notice
        })
    }

    /// `f` with the config file as this process knows it, and what it holds now.
    pub(super) fn on_config<T>(&mut self, f: impl FnOnce(&mut config::Base, Settings, Profiles) -> T) -> T {
        let mut base = std::mem::take(&mut self.config_base);
        let profiles = Profiles {
            connections: &self.profiles,
            tunnels: &self.presets,
            sessions: Some(&self.session_presets),
            environments: Some(self.policies.environments()),
            default_rules: Some(self.policies.default_rules()),
            folders: &self.folders,
            last_used: self.last_used,
        };
        let settings = Settings {
            version: self.config_version,
            language: self.lang_setting.as_str(),
            icons: self.icons,
            theme: &self.theme_name,
            default_source: self.default_source,
            prefs: self.prefs,
        };
        // A look at the file waits meanwhile: what is saved here is no change of others.
        let known = self.config_known.clone();
        let mut held = known.hold();
        let out = f(&mut base, settings, profiles);
        super::config_look::keep(&mut held, &base);
        drop(held);
        self.config_base = base;
        out
    }

    /// [`App::persist`], with the reason a write failed as a fault, and nothing undone.
    pub(super) fn try_persist(&mut self) -> Result<Option<Notice>, datarig_core::fault::Fault> {
        // The launch-time password move rewrites the file when it finishes; save then.
        if self.migrating {
            self.persist_deferred = true;
            return Ok(None);
        }
        let Some(path) = self.config_path.clone() else {
            return Ok(self.config_broken.then(|| Notice::new(Label::ConfigReadonly, Level::Warning)));
        };
        let saved = match self.on_config(|base, settings, profiles| base.save(&path, settings, profiles)) {
            Ok(s) => s,
            Err(f) => {
                // In full in Messages: the status bar cuts it.
                let f = if f.is_config_conflict() { self.or_earlier(f) } else { f };
                if f.is_config_conflict() {
                    let error = self.fault_words(&f);
                    self.notices.push(Notice::new(Msg::ConfigSaveFailed { error }, Level::Error));
                }
                return Err(f);
            }
        };
        for p in &mut self.profiles {
            p.origin = Some(p.name.clone());
        }
        for e in self.policies.environments_mut() {
            e.origin = Some(e.name.clone());
        }
        for p in &mut self.session_presets {
            p.origin = Some(p.name.clone());
        }
        self.keep();
        // By the names that the items have now, and without what was deleted or set anew.
        self.set_unread(self.config_base.unread().to_vec());
        if saved.foreign {
            self.notices.push(Notice::new(Label::ConfigForeign, Level::Info));
        }
        let replaced = saved.replaced.into_iter().map(|(key, value)| match value {
            Some(value) => Notice::new(Msg::ConfigReplaced { key, value }, Level::Warning),
            None => Notice::new(Msg::ConfigReplacedDefault { key }, Level::Warning),
        });
        let replaced: Vec<Notice> = replaced.collect();
        self.notices.extend(replaced.iter().cloned());
        Ok(replaced.into_iter().next())
    }
}

/// What a change can be undone to ([`App::persist`]): how it was right before it.
#[derive(Clone, Default)]
pub(super) struct Kept {
    profiles: Vec<ConnectionConfig>,
    folders: Folders,
    presets: Vec<datarig_core::profile::tunnel::TunnelPreset>,
    policies: Policies,
    session_presets: Vec<datarig_core::profile::session::SessionPreset>,
    default_source: datarig_core::secret::DefaultSource,
    prefs: config::Prefs,
}
